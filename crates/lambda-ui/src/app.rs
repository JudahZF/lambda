//! The app frame: the top bar, the banners, the name bar, the current
//! screen and its overlays.
//!
//! A screen draws from the [`Mirror`] and the [`View`], and asks for engine
//! work by pushing [`Command`]s into its [`Cx`]. The app sends them after
//! the frame. So no screen holds the session while it draws.

use std::sync::Arc;
use std::time::Duration;

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusId, ChannelId, CueId, DcaId, DirectTap, Edit, FxId, FxKind, GroupRef, InsertSlot, IoChannel,
    LayerItem, MidiPattern, ModelError, OutputSource, ParamRef, ParamSet, ParamValue, PresetFx,
    PresetId, SceneId, Show, ShowId, SoftKeyId, SourceSide, StreamId, StripRef, TemplateId,
};
use lambda_protocol::{
    ClientToken, EngineKind, HostRequest, PluginRequest, PresetRequest, Request, RequestId,
    ShowRequest,
};

use crate::connect::Connector;
use crate::edits::{
    Changes, Clipboard, Copied, NameStrips, NewBus, NewChannels, Recall, SendForm, copy_strip,
    paste_insert, paste_sends, paste_strip, reset_insert, reset_strip,
};
use crate::install::Installer;
use crate::link::{EngineLink, FileLink, LinkState};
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
use crate::screens::strip::rail_colour;
use crate::session::Session;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    focus_outline, galley, list_row, paint_text, pill, tabs, text, toggle,
};
use crate::theme::{
    self, BANNER, CONTROL, DOT, HAIRLINE, NAME_BAR, ROW, Role, TOP_BAR, Token, radius, space,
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
    /// The host's recorder and player.
    Recorder,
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
    pub const ALL: [Self; 9] = [
        Self::Mixer,
        Self::Strip,
        Self::Meters,
        Self::Patch,
        Self::Scenes,
        Self::Recorder,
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
            Self::Recorder => "Recorder",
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
    /// The mix picker of the strip page's mix column for a strip: no mix,
    /// or a bus, and the removal of the strip's send to the mix bus.
    MixPicker(StripRef),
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
    /// A new tie line: the input, which opens the [`Overlay::OutputPicker`]
    /// of that tie line.
    AddTie,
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
    /// The picker for a column of the main section: a strip, Cue or Mixed
    /// bus.
    MainColumn {
        /// The column, in [`crate::screens::mixer::main_columns`].
        column: usize,
        /// True when a pick goes on a new column after it.
        add: bool,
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
    /// The preamps of a channel, from the mixer's gain reading.
    Preamp(ChannelId),
    /// The automixer, at this group (`None`: the first).
    Automix(Option<lambda_model::AutomixGroupId>),
    /// A gang's name, links, suspension, members and removal.
    Gang(lambda_model::GangId),
    /// The personal mix's groups of sources, on this client.
    SendGroups,
    /// The Screen panel of the top bar: the display scale, the lock and
    /// the engine readouts.
    Screen,
}

/// A change that cannot be undone, after the first click on its action and
/// before the second. See [`crate::theme::widgets::two_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Armed {
    /// Remove a scene.
    RemoveScene(SceneId),
    /// Store the current mix into a scene, in place of its values.
    UpdateScene(SceneId),
    /// Recall a scene, when the Scenes screen asks to confirm a recall.
    RecallScene(SceneId),
    /// Store the current values of part of the mix into several scenes
    /// (Update across scenes).
    UpdateScenes,
    /// Copy a scene's scope to several scenes.
    CopyScope,
    /// Remove a cue list.
    RemoveCueList(lambda_model::CueListId),
    /// Remove a cue from its list.
    RemoveCue(lambda_model::ListCueId),
    /// Remove the action at this index of a scene.
    RemoveAction(SceneId, usize),
    /// Remove the MIDI or OSC send at this index of a scene.
    RemoveSceneSend(SceneId, usize),
    /// Remove the OSC target at this index.
    RemoveOscTarget(usize),
    /// Remove an FX instance and its settings.
    RemoveFx(FxId),
    /// Paste an FX in place of the FX in this position and its settings.
    ReplaceFx(InsertSlot),
    /// Remove a send and its level.
    RemoveSend(StripRef, BusId),
    /// Load a stored show in place of the running show.
    LoadShow(ShowId),
    /// Load an autosave generation in place of the running show.
    LoadAutosave(lambda_model::StateHash),
    /// Import a show file whose ID or name is in the library already.
    ImportShow,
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
    /// Import a preset file whose presets replace or have the names of
    /// presets in the library.
    ImportPresets,
    /// Recall a strip preset onto a strip, in place of its inserts.
    RecallStrip(StripRef),
    /// Remove a DCA or mute group; its members stay.
    RemoveGroup(GroupRef),
    /// Remove a gang; its members stay as they are.
    RemoveGang(lambda_model::GangId),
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
    /// Restart the Windows plug-in VM: its plug-ins pass dry audio until it
    /// runs again.
    RestartVm,
    /// Remove a preamp from the show and its scenes.
    RemovePreamp(lambda_model::PreampId),
    /// Remove the Mackie Control surface from the host settings.
    RemoveSurface,
    /// Remove the extender at this place of the surface draft.
    RemoveExtender(usize),
    /// Remove the MIDI binding at this index of the MIDI map.
    RemoveBinding(usize),
    /// Forget the saved engine at this address.
    ForgetEngine(String),
    /// Take a channel out of a gang.
    RemoveGangMember(lambda_model::GangId, lambda_model::ChannelId),
    /// Remove a network route, named by its row.
    RemoveRoute(String),
    /// Remove the main column at this index.
    RemoveMainColumn(usize),
    /// Remove a loudness meter.
    RemoveLoudness(lambda_model::LoudnessTap),
    /// Remove the personal mix group at this index.
    RemoveSendGroup(usize),
    /// Start or stop a recording.
    Recorder(screens::recorder::Armed),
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
    /// The armed verb of the top bar: the next click on a target acts.
    pub verb: Option<Verb>,
    /// What Copy copied, for Paste.
    pub clipboard: Option<Clipboard>,
    /// The DCA whose members the mixer shows in place of the shown layer.
    /// While it is on, [`View::layer`] is the page of the spill.
    pub spill: Option<Spill>,
    /// The state of the soft key editor.
    pub soft_keys: SoftKeysView,
    /// The taps of the Tap tempo soft keys, on the UI clock ([`Cx::now`]).
    pub tap: lambda_model::TapEstimator,
    /// The operator's display scale (Setup).
    pub scale: theme::DisplayScale,
    /// True: a text field that takes the focus by a touch brings the
    /// on-screen keyboard ([`theme::keyboard`]). The program around the
    /// app sets it, as it sets the scale: on in the native app, off in a
    /// browser, which has its own keyboard. The number pad and the PIN pad
    /// do not depend on it.
    pub keyboard: bool,
    /// The scale before the operator changed it, and the time of the
    /// change, while the "Keep this size?" prompt waits
    /// ([`screens::setup::scale_prompt`]).
    pub scale_trial: Option<(theme::DisplayScale, f64)>,
    /// The personal mix's groups, which stay on this client.
    pub personal: screens::personal::PersonalView,
    /// The warnings that the operator put away on the Mixer and the Strip
    /// screens ([`screens::notice::key`]), until their words change.
    pub hidden_notices: Vec<String>,
    /// The page of the mixer's columns when they do not all fit
    /// ([`screens::mixer::layout`]).
    pub page: usize,
    /// The selection whose page the mixer showed last
    /// ([`screens::mixer::follow_selection`]).
    pub followed: Option<StripRef>,
    /// The surface lock ([`screens::access`]).
    pub surface: screens::access::SurfaceLock,
    /// True while the Screen panel shows the PIN pad of the next lock.
    pub screen_pin: bool,
    /// The recording that moves to or from the operator's files.
    pub recorder: screens::recorder::Transfers,
    /// The cue bus of this client: its Solo keys, clear solo,
    /// cue meter, key listen and talkback dim act on it. It starts on Cue
    /// A and lasts for the session; the subscription tells the engine.
    pub cue: CueId,
    /// What a strip's Solo key sends: PFL or AFL. The Cue column's switch
    /// sets it; it lasts for the session and stays on this client.
    pub solo_key: screens::strip::SoloKey,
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
            copy(cx.view, show, target).map(|line| (Changes::default(), line))
        }
        Verb::Paste => paste(cx.view, show, target),
        Verb::Reset => reset(cx.view, show, target),
    };
    let note = |line, refused| Notice::Note {
        title: verb.label(),
        line,
        refused,
    };
    // A paste or a reset says what it did once the engine committed it; a
    // refusal shows the engine's reason.
    cx.commands.push(match done {
        Ok((changes, line)) => Command::Changes(changes, Some(note(line, false))),
        Err(line) => Command::Note(note(line, true)),
    });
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

/// Sends `changes` as one request: the engine commits the edits and the
/// parameter sets together, or neither.
pub(crate) fn send_changes(cx: &mut Cx<'_>, changes: Changes) {
    cx.commands.push(Command::Changes(changes, None));
}

/// The changes that paste the clipboard onto `target`, and the line to
/// show when the engine commits them.
fn paste(view: &View, show: &Show, target: Target) -> Result<(Changes, String), String> {
    let Some(clipboard) = view.clipboard.as_ref() else {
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
            let strips = gang_strips(view, strip);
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
    Ok((changes.map_err(|e| model_error_text(&e, Some(show)))?, line))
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

/// The changes that reset `target` to its defaults, and the line to show
/// when the engine commits them.
fn reset(view: &View, show: &Show, target: Target) -> Result<(Changes, String), String> {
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
            let strips = gang_strips(view, strip);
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
    let changes = Changes {
        edits: Vec::new(),
        sets,
    };
    Ok((changes, line))
}

impl Default for View {
    fn default() -> Self {
        Self {
            recorder: screens::recorder::Transfers::default(),
            cue: CueId::A,
            solo_key: screens::strip::SoloKey::Pfl,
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
            verb: None,
            clipboard: None,
            spill: None,
            soft_keys: SoftKeysView::default(),
            tap: lambda_model::TapEstimator::default(),
            scale: theme::DisplayScale::default(),
            keyboard: true,
            scale_trial: None,
            personal: screens::personal::PersonalView::default(),
            hidden_notices: Vec::new(),
            page: 0,
            followed: None,
            surface: screens::access::SurfaceLock::default(),
            screen_pin: false,
        }
    }
}

impl View {
    /// Ends every pending prompt, selection and armed two-step: each holds
    /// what it showed of one engine run (the matrix Replace prompt and tap
    /// selection, the soundcheck panel and its shortcut prompts). For a new
    /// link, a new run of the engine and a new access.
    pub fn forget_prompts(&mut self) {
        self.armed = None;
        let matrix = &mut self.patch.matrix;
        matrix.confirm = None;
        matrix.pick = None;
        matrix.stale = None;
        self.patch.shortcut = None;
        self.patch.shortcut_stale = None;
        self.patch.soundcheck = false;
        self.patch.start_armed = None;
    }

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
    /// A request whose note shows when the engine answers that it is done
    /// (a refusal shows its own reason).
    Noted(Request, Notice),
    /// A transaction, based on the mirror's revision when it goes.
    Transact(Vec<Edit>),
    /// Edits and parameter sets that the engine commits or refuses as a
    /// whole ([`Session::change`]). The note, if any, shows when the engine
    /// commits them.
    Changes(Changes, Option<Notice>),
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
    /// The operator's files, for show export and import. `None`: the app
    /// has no file access.
    pub files: Option<&'a mut dyn FileLink>,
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
    /// A note of the UI, such as what a paste did.
    Info,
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
    /// Clear the show recovery of the host report for every client: the
    /// app sends `HostRequest::DismissRecovery`.
    DismissRecovery,
    /// Open the Setup screen.
    OpenSetup,
    /// Arm "Measure again": the next click confirms it.
    MeasureCosts,
    /// Confirm "Measure again": the app sends `HostRequest::MeasureCosts`.
    ConfirmMeasure,
}

impl NoticeAction {
    /// The label of the action.
    pub const fn label(self) -> &'static str {
        match self {
            Self::RestartEngine => "Restart engine",
            Self::ReturnToMain => "Return to main",
            Self::DismissRecovery => "Dismiss",
            Self::OpenSetup => "Setup",
            Self::MeasureCosts => "Measure again",
            Self::ConfirmMeasure => "Confirm measure",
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
    /// The actions at the right of the banner.
    pub actions: Vec<NoticeAction>,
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
    /// What the client that enters the code may change.
    pub access: lambda_protocol::Access,
}

/// What the operator did with a [`PairingRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingAction {
    /// Give the code this access, with no new code.
    Access(lambda_protocol::Access),
    /// Close the request.
    Dismiss,
    /// Cancel the code and clear the wrong-code lock, then close the
    /// request. Paired clients stay paired.
    Reset,
}

/// What the operator asked of the program around the app in one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// The engine run and the access that the prompts were made for
    /// ([`View::forget_prompts`]).
    engine: (Option<lambda_protocol::RunId>, lambda_protocol::Access),
    network: Option<Box<dyn NetworkLink>>,
    connector: Option<Box<dyn Connector>>,
    files: Option<Box<dyn FileLink>>,
}

impl LambdaApp {
    /// An app on `link`. Installs the theme on `ctx`. `token` goes in
    /// the hello; the in-process link needs none.
    pub fn new(ctx: &egui::Context, link: Box<dyn EngineLink>, token: Option<ClientToken>) -> Self {
        theme::install(ctx);
        Self {
            session: Session::new(link, token),
            view: View::default(),
            engine: (None, lambda_protocol::Access::default()),
            network: None,
            connector: None,
            files: None,
        }
    }

    /// Adds show export and import, through the operator's files.
    #[must_use]
    pub fn with_files(mut self, files: Box<dyn FileLink>) -> Self {
        self.files = Some(files);
        self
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
        self.view.forget_prompts();
        self.view.selected = None;
        self.view.extra.clear();
        self.view.insert = None;
        self.view.overlay = None;
        self.view.rename = None;
        self.view.title_edit = None;
        self.view.mix = None;
        self.view.group_mix = None;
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
            _ if !screens::access::shows(self.session.mirror().access(), screen) => false,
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

    /// The operator's display scale, for the program around the app to
    /// keep for this client; it sets it back through [`Self::view_mut`].
    pub fn display_scale(&self) -> theme::DisplayScale {
        self.view.scale
    }

    /// The personal mix's groups, for the program around the app to keep
    /// for this client (with [`screens::personal::groups_text`]); it sets
    /// them back through [`Self::view_mut`].
    pub fn send_groups(&self) -> &[screens::personal::SendGroup] {
        &self.view.personal.groups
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
        // The on-screen keyboard's keys reach the field before any widget.
        theme::keyboard::begin(ui.ctx(), self.view.keyboard);
        let now = ui.input(|input| input.time);
        // A dropped link ends the prompts, also when it opens again to the
        // same engine run.
        let dropped = self.session.pump(now);
        let mirror = self.session.mirror();
        let engine = (mirror.run(), mirror.access().clone());
        if dropped || engine != self.engine {
            self.view.forget_prompts();
            self.engine = engine;
        }
        self.take_answers();
        screens::access::follow(&mut self.view, self.session.mirror());
        let locked = self.view.surface.is_locked();
        if !self.has_screen(self.view.screen) {
            self.view.screen = Screen::Mixer;
        }
        let screens: Vec<Screen> = Screen::ALL
            .into_iter()
            .filter(|screen| self.has_screen(*screen))
            .collect();
        // The display scale is the zoom of the context, from the next frame.
        // A scale that leaves less than the least width (a stored scale of
        // an older version, or a narrower window) falls back to 100 %.
        let pixels = ui.ctx().content_rect().width() * ui.ctx().zoom_factor();
        if self.view.scale_trial.is_none() && !self.view.scale.fits(pixels) {
            self.view.scale = theme::DisplayScale::X100;
        }
        ui.ctx().set_zoom_factor(self.view.scale.factor());
        let link = self.session.link_state();
        let failure = self.session.link_failure();
        let midi = self.session.take_midi();
        let mut engine_notices = self.report_notices(link, now);
        // The operator's notices (the engine's and the host program's) are
        // not a musician's: a mix client gets none; a view client gets them
        // read-only, with no action that takes it to a screen or a request
        // that it has no right to.
        let mut host_notices = host.notices.clone();
        match self.session.mirror().access() {
            lambda_protocol::Access::Full => {}
            lambda_protocol::Access::Mix(_) => {
                engine_notices.clear();
                host_notices.clear();
            }
            lambda_protocol::Access::View => {
                for notice in engine_notices.iter_mut().chain(&mut host_notices) {
                    notice.actions.clear();
                }
            }
        }
        // "Measure again" waits for its second click: it shows its confirm.
        if self.view.armed == Some(Armed::Host(screens::setup::host::Armed::MeasureCosts)) {
            for kind in engine_notices
                .iter_mut()
                .flat_map(|notice| &mut notice.actions)
            {
                if *kind == NoticeAction::MeasureCosts {
                    *kind = NoticeAction::ConfirmMeasure;
                }
            }
        }
        // While the pairing modal shows, Esc is for it alone. Else it
        // cancels a typed value, closes the overlay, cancels a rename in
        // place, disarms a change, disarms the verb, ends the spill, keeps
        // only the primary of a selection of many, ends the mix, or
        // dismisses the notice: the first that applies.
        // While a plug-in's editor has the keys, Esc only takes them back.
        if host.pairing.is_none()
            && !locked
            && !screens::plugin::holds_keys(ui.ctx())
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
            && !theme::pad::cancel(ui.ctx())
            && self.view.overlay.take().is_none()
            && self.view.title_edit.take().is_none()
            && self.view.armed.take().is_none()
            && self.view.patch.start_armed.take().is_none()
            && self.view.setup.remote.revoke.take().is_none()
            && self.view.verb.take().is_none()
            && !self.view.end_spill()
            && !self.view.clear_extra()
            && self.view.mix.take().is_none()
            && self.view.group_mix.take().is_none()
        {
            self.session.dismiss_notice();
        }
        let may_change =
            screens::access::may_change(self.session.mirror().access(), &self.view.surface);
        let mut dismiss = false;
        // The session subscribes with this client's cue bus.
        self.session.mirror().set_cue_bus(self.view.cue);
        let mut cx = Cx {
            mirror: self.session.mirror(),

            view: &mut self.view,
            commands: Vec::new(),
            now,
            online: link == LinkState::Connected && self.session.mirror().is_live() && may_change,
            midi,
            local: self.session.is_local(),
            files: match self.files.as_deref_mut() {
                Some(files) => Some(files),
                None => None,
            },
        };
        settle_view(&mut cx);
        if host.pairing.is_none() && !locked {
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
        let mut host_action = None;
        let access = screens::access::banner(cx.mirror.access());
        let all: Vec<&HostNotice> =
            (engine_notices.iter().chain(&access).chain(&host_notices)).collect();
        // On the Mixer and the Strip screens the faders keep their room: one
        // row, the closed link, a refusal or the most severe notice that the
        // operator did not put away, with "N more" for the rest.
        let compact = matches!(cx.view.screen, Screen::Mixer | Screen::Strip);
        let mut rows = 0;
        if link == LinkState::Disconnected {
            let connect = screens.contains(&Screen::Connect);
            // A refusal that the link row covers goes into its list.
            let refusal = (cx.mirror.notice()).map(|notice| {
                let text = screens::notice::NoticeText::of(notice, cx.mirror.show());
                HostNotice {
                    level: screens::notice::level(notice),
                    title: text.title,
                    // The list has room for every reason in full.
                    message: text.details.join("\n"),
                    actions: Vec::new(),
                }
            });
            let listed: Vec<&HostNotice> = refusal.iter().chain(all.iter().copied()).collect();
            let others = if compact { &listed[..] } else { &[][..] };
            fault_panel(egui::Id::new("link-fault")).show_inside(ui, |ui| {
                let (clicked, other) = screens::notice::link_line(ui, failure, connect, others);
                if clicked {
                    cx.view.screen = Screen::Connect;
                    cx.view.overlay = None;
                }
                if let Some(other) = other {
                    host_action = Some(HostAction::Notice(other));
                }
            });
            rows += 1;
        }
        if cx.mirror.notice().is_some() && !(compact && rows > 0) {
            let others = if compact { &all[..] } else { &[][..] };
            fault_panel(egui::Id::new("fault")).show_inside(ui, |ui| {
                let (dismissed, other) = screens::notice::fault_line(ui, &mut cx, others);
                dismiss = dismissed;
                if let Some(other) = other {
                    host_action = Some(HostAction::Notice(other));
                }
            });
            rows += 1;
        }
        if compact && rows == 0 {
            let hidden = |notice: &&HostNotice| {
                cx.view
                    .hidden_notices
                    .contains(&screens::notice::key(notice))
            };
            let first = (all.iter().copied())
                .filter(|notice| !hidden(notice))
                .min_by_key(|notice| notice.level != NoticeLevel::Fault);
            if let Some(notice) = first {
                fault_panel(egui::Id::new("host-fault")).show_inside(ui, |ui| {
                    let others: Vec<&HostNotice> = (all.iter().copied())
                        .filter(|other| *other != notice)
                        .collect();
                    // "View only" stays: every control is off, and it says why.
                    let hideable = access.as_ref() != Some(notice);
                    match screens::notice::compact_line(ui, notice, &others, hideable) {
                        Some(screens::notice::Compact::Act(action)) => {
                            host_action = Some(HostAction::Notice(action));
                        }
                        Some(screens::notice::Compact::Hide(key)) => {
                            cx.view.hidden_notices.push(key);
                        }
                        Some(screens::notice::Compact::Show(_)) | None => {}
                    }
                });
            } else if !all.is_empty() {
                // Every notice is put away: a small "N hidden" keeps them in
                // reach.
                let height = BANNER;
                egui::Panel::top(egui::Id::new("hidden-notices"))
                    .exact_size(height)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(Token::Base.color()))
                    .show_inside(ui, |ui| match screens::notice::hidden_line(ui, &all) {
                        Some(screens::notice::Compact::Act(action)) => {
                            host_action = Some(HostAction::Notice(action));
                        }
                        Some(screens::notice::Compact::Show(key)) => {
                            cx.view.hidden_notices.retain(|hidden| *hidden != key);
                        }
                        Some(screens::notice::Compact::Hide(_)) | None => {}
                    });
            }
        } else if !compact {
            for (index, notice) in all.iter().enumerate() {
                fault_panel(egui::Id::new(("host-fault", index))).show_inside(ui, |ui| {
                    if let Some(action) = screens::notice::host_line(ui, notice) {
                        host_action = Some(HostAction::Notice(action));
                    }
                });
            }
        }
        // A put-away notice comes back when its words change.
        let keys: Vec<String> = all
            .iter()
            .map(|notice| screens::notice::key(notice))
            .collect();
        cx.view.hidden_notices.retain(|key| keys.contains(key));
        let mut new_link = None;
        let central = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Token::Base.color()))
            .show_inside(ui, |ui| {
                // A screen paints inside the central panel only: never over
                // the top bar, the name bar or the soft keys.
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                match cx.view.screen {
                    Screen::Mixer => match (cx.mirror.access(), cx.mirror.show()) {
                        (lambda_protocol::Access::Mix(buses), Some(show)) => {
                            screens::personal::show(ui, &mut cx, show, buses);
                        }
                        _ => screens::mixer::show(ui, &mut cx),
                    },
                    Screen::Strip => screens::editor::show(ui, &mut cx),
                    Screen::Meters => screens::meters::show(ui, &mut cx),
                    Screen::Patch => screens::patch::show(ui, &mut cx),
                    Screen::Scenes => screens::scenes::show(ui, &mut cx),
                    Screen::Recorder => screens::recorder::show(ui, &mut cx),
                    Screen::Setup => screens::setup::show(ui, &mut cx),
                    Screen::Network => {
                        if let Some(network) = self.network.as_deref_mut() {
                            screens::network::show(ui, &mut cx, network);
                        }
                    }
                    Screen::Connect => {
                        if let Some(connector) = self.connector.as_deref_mut() {
                            new_link =
                                screens::connect::show(ui, &mut cx, connector, link, failure);
                        }
                    }
                }
            });
        screens::overlay::show(ui.ctx(), &mut cx);
        screens::access::view_hint(ui.ctx(), central.response.rect, cx.mirror.access());
        screens::access::show_lock(ui.ctx(), &mut cx.view.surface);
        screens::screen::scale_prompt(ui.ctx(), &mut cx);
        theme::widgets::reason_line(ui.ctx());
        let pairing = host
            .pairing
            .as_ref()
            .filter(|_| !locked)
            .and_then(|request| {
                // The buses are this machine's only while it shows its own engine.
                let show = cx.mirror.show().filter(|_| cx.local);
                screens::overlay::pairing(ui.ctx(), request, show)
            })
            .map(HostAction::Pairing);
        theme::keyboard::end(ui.ctx(), cx.view.keyboard);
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
        let measure = Armed::Host(screens::setup::host::Armed::MeasureCosts);
        // A closed link drops these; the top bar shows the link state.
        let request = match action {
            Some(HostAction::Notice(NoticeAction::OpenSetup)) => {
                self.view.screen = Screen::Setup;
                // The notice is about the engine's budget and costs.
                screens::setup::open_section(&mut self.view, screens::setup::Section::Engine);
                self.view.overlay = None;
                return None;
            }
            Some(HostAction::Notice(NoticeAction::MeasureCosts)) => {
                self.view.armed = Some(measure);
                return None;
            }
            Some(HostAction::Notice(NoticeAction::ConfirmMeasure)) => {
                self.view.armed = None;
                let run = self.session.mirror().run();
                let group = screens::setup::host::Group::Costs;
                if let Ok(id) = (self.session).request(Request::Host(HostRequest::MeasureCosts)) {
                    self.view.setup.host.sent = Some((group, id));
                    self.view.setup.host.measuring = run;
                }
                return None;
            }
            Some(HostAction::Notice(NoticeAction::ReturnToMain)) => Request::HandOver,
            Some(HostAction::Notice(NoticeAction::DismissRecovery)) => {
                Request::Host(HostRequest::DismissRecovery)
            }
            _ => return action,
        };
        let _ = self.session.request(request);
        None
    }
}

impl LambdaApp {
    /// The notices of the engine's host report while the link is open.
    fn report_notices(&self, link: LinkState, now: f64) -> Vec<HostNotice> {
        let mirror = self.session.mirror();
        match (link, mirror.host()) {
            (LinkState::Connected, Some((report, at))) => {
                let mut notices = screens::notice::report_notices(
                    report,
                    now - at,
                    mirror.show(),
                    self.session.is_local(),
                );
                notices.extend(screens::recorder::gap_notices(mirror.recorder()));
                notices
            }
            _ => Vec::new(),
        }
    }

    /// Gives the show library, the plug-in view and the preset library the
    /// answers to their requests, once they came or were lost with the
    /// link.
    fn take_answers(&mut self) {
        // A recording's transfer goes on, on any screen.
        (self.view.recorder).follow(&mut self.session, self.files.as_deref_mut());
        if let Some(id) = self.view.setup.library.waiting() {
            let answer = self.session.take_answer(id);
            if answer.is_some() || !self.session.mirror().pending().contains_key(&id) {
                // The next chunk of an export or import goes at once, on
                // any screen.
                if let Some(next) = self.view.setup.library.answered(answer.as_ref()) {
                    self.send(vec![Command::Show(next)]);
                }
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
                // The next chunk of a preset export or import goes at once.
                if let Some(next) = self.view.library.answered(id, answer.as_ref()) {
                    self.send(vec![Command::Preset(next)]);
                }
            }
        }
        if let Some(first) = self.view.library.follow_files(self.files.as_deref_mut()) {
            self.send(vec![Command::Preset(first)]);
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
                Command::Noted(request, done) => self.session.request_noted(request, done),
                Command::Transact(edits) => self.session.transact(edits),
                Command::Changes(changes, done) => {
                    let _ = self.session.change(changes.edits, changes.sets, done);
                    continue;
                }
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
/// mode).
fn settle_view(cx: &mut Cx<'_>) {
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
        || theme::pad::is_open(ui.ctx())
        || screens::plugin::holds_keys(ui.ctx())
        || screens::preamp::holds_keys(ui.ctx())
        || theme::rotary::holds_keys(ui.ctx())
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
        // The fader and mute keys act only where the strip shows.
        let Some(strip) = cx.view.selected.filter(|strip| match cx.view.screen {
            Screen::Strip => true,
            Screen::Mixer => screens::mixer::shows(ui.ctx(), *strip),
            _ => false,
        }) else {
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
/// screen. The soft key bar shows while the show has a soft key. The top
/// bar has rows for its states when they do not fit the first row
/// ([`Fold`], [`Bar`]).
fn bars(ui: &mut Ui, cx: &mut Cx<'_>, link: LinkState, screens: &[Screen]) {
    let panel = |panel: egui::Panel, size| {
        panel
            .exact_size(size)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(Token::Base.color()))
    };
    let bar = Bar::of(ui, cx, link, screens);
    let row = CONTROL + space::S8;
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let height = TOP_BAR + row * bar.rows.len() as f32;
    let head = panel(egui::Panel::top("head"), height)
        .show_inside(ui, |ui| top_bar(ui, cx, link, screens, &bar));
    let bottom = head.response.rect.bottom();
    ui.data_mut(|data| data.insert_temp(theme::widgets::top_bar_key(), bottom));
    // A mix client has its personal mix only: no name bar, no soft keys.
    if matches!(cx.mirror.access(), lambda_protocol::Access::Mix(_)) {
        ui.data_mut(|data| data.remove::<f32>(theme::widgets::foot_key()));
        return;
    }
    let names = panel(egui::Panel::bottom("names"), NAME_BAR)
        .show_inside(ui, |ui| screens::names::show(ui, cx));
    let mut foot = names.response.rect.top();
    let folded = screens::softkeys::folded(ui.ctx()) && !cx.view.soft_keys.open;
    if !folded
        && cx
            .mirror
            .show()
            .is_some_and(|show| !show.soft_keys.is_empty())
    {
        let keys = panel(egui::Panel::bottom("soft-keys"), screens::softkeys::BAR)
            .show_inside(ui, |ui| screens::softkeys::bar(ui, cx));
        foot = keys.response.rect.top();
    }
    ui.data_mut(|data| data.insert_temp(theme::widgets::foot_key(), foot));
}

/// How the top bar fits its items into the width, in this order of steps:
/// each step also does what the steps before it do. The must-show items
/// never fold: the engine status (the pill, DSP, misses and underruns)
/// keeps its room first; the take's mark stays in the first row; the
/// states (a selection of many, a mix, a group mix or a spill with its
/// exit, the safety states with their action) move to rows of their own
/// before the tabs fold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fold {
    /// Everything shows.
    Nothing,
    /// The show's channel and bus counts.
    Counts,
    /// The clipboard's words and "Soft keys…".
    Words,
    /// The scene reading ([`scene_reading`]).
    Scenes,
    /// The word "Lambda"; λ stays.
    Wordmark,
    /// The states go to rows of their own, and the take's mark is its
    /// time alone.
    StatesBelow,
    /// The tabs and the show's name: a menu named after the screen
    /// (`Mixer…`) lists the screens.
    Tabs,
    /// Copy, Paste and Reset go into the menu, and the engine pill is
    /// short.
    Verbs,
}

/// The gap between two parts of the top bar.
const GAP: f32 = space::S12;

/// One item of the top bar's states, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The count of a selection of many, Clear, and "Link as gang…".
    Selection,
    /// The active mix and End mix.
    Mix,
    /// The active group mix and End mix.
    GroupMix,
    /// The spill and End spill.
    Spill,
    /// The safety states with their actions.
    Safety(screens::signals::SafetyLook),
    /// The armed verb's words.
    Verb,
}

/// The top bar of this frame: the widths of its parts, measured with the
/// text layout before anything draws, the fold that fits them, and the
/// rows of states under the first row. It is a function of the show, the
/// view and the width alone, so the same state gives the same bar on the
/// next frame.
struct Bar {
    fold: Fold,
    /// The width of each part of the first row that shows at `fold`, in
    /// order. A part of width 0 does not show.
    lambda: f32,
    wordmark: f32,
    show: f32,
    counts: f32,
    scenes: f32,
    tabs: f32,
    menu: f32,
    /// The take's mark in full words, and its time alone.
    mark: [f32; 2],
    states: f32,
    verbs: f32,
    words: f32,
    /// The states of the first row while the fold keeps them there.
    inline: Vec<(State, f32)>,
    /// The rows of states under the first row, with each item's width.
    rows: Vec<Vec<(State, f32)>>,
}

impl Bar {
    /// Measures the bar for the width of `ui` and chooses its fold.
    fn of(ui: &Ui, cx: &Cx<'_>, link: LinkState, screens: &[Screen]) -> Self {
        let operator = !matches!(cx.mirror.access(), lambda_protocol::Access::Mix(_));
        let width = ui.available_width() - space::S12 * 2.0;
        let text =
            |words: &str, role: Role| galley(ui, words, role, Token::Text, f32::INFINITY).size().x;
        let show = cx.mirror.show();
        let labels: Vec<&str> = screens.iter().map(|screen| screen.label()).collect();
        let menu = format!("{}…", cx.view.screen.label());
        let states = state_items(cx);
        let safety = screens::signals::safety_widths(ui, cx.mirror).filter(|_| operator);
        let state_widths: Vec<(State, f32)> = (states.iter())
            .map(|state| (*state, state_width(ui, cx, *state)))
            .collect();
        let verb = (cx.view.verb.is_some() && operator).then(|| state_width(ui, cx, State::Verb));
        let mut inline = state_widths.clone();
        if let Some(widths) = safety {
            inline.push((State::Safety(widths[0].0), widths[0].1));
        }
        inline.extend(verb.map(|width| (State::Verb, width)));
        let mark = |short: bool| {
            if operator {
                screens::recorder::mark_width(ui, cx, short)
            } else {
                0.0
            }
        };
        let mut bar = Self {
            fold: Fold::Nothing,
            lambda: text("λ", Role::Wordmark),
            wordmark: text("Lambda", Role::Wordmark),
            show: show.map_or(0.0, |show| text(&show.name, Role::Body)),
            counts: show.map_or(0.0, |show| text(&counts(show), Role::Body)),
            scenes: if operator {
                scene_reading_width(ui, cx)
            } else {
                0.0
            },
            tabs: theme::widgets::tabs_width(ui, &labels),
            menu: theme::widgets::toggle_width(ui, &menu),
            mark: [mark(false), mark(true)],
            states: inline.iter().map(|(_, width)| width + space::S6).sum(),
            verbs: if operator { verbs_width(ui, cx) } else { 0.0 },
            words: if operator { words_width(ui, cx) } else { 0.0 },
            inline,
            rows: Vec::new(),
        };
        let engine = |fold: Fold| status_width(ui, cx.mirror, link, fold == Fold::Verbs);
        bar.fold = [
            Fold::Nothing,
            Fold::Counts,
            Fold::Words,
            Fold::Scenes,
            Fold::Wordmark,
            Fold::StatesBelow,
            Fold::Tabs,
        ]
        .into_iter()
        .find(|fold| bar.used(*fold) <= width - engine(*fold) - GAP * 2.0)
        .unwrap_or(Fold::Verbs);
        if bar.fold >= Fold::StatesBelow {
            bar.rows = pack(width, &state_widths, safety, verb);
        }
        bar
    }

    /// The width that the first row's left part takes at `fold`: each part
    /// that shows and the gap after it.
    fn used(&self, fold: Fold) -> f32 {
        let shows = |shows: bool, width: f32| if shows { width } else { 0.0 };
        let parts = [
            self.lambda,
            self.mark[usize::from(fold >= Fold::StatesBelow)],
            if fold < Fold::Tabs {
                self.tabs
            } else {
                self.menu
            },
            shows(fold < Fold::Wordmark, self.wordmark),
            shows(fold < Fold::Tabs, self.show),
            shows(fold < Fold::Counts, self.counts),
            shows(fold < Fold::Scenes, self.scenes),
            shows(fold < Fold::StatesBelow, self.states),
            shows(fold < Fold::Verbs, self.verbs),
            shows(fold < Fold::Words, self.words),
        ];
        (parts.iter())
            .filter(|width| **width > 0.0)
            .map(|width| width + GAP)
            .sum()
    }
}

/// The states in rows of `width`, in order: each item in the row before
/// while it fits, else in a new row. The safety states take the first of
/// full words, short words and "N warnings" that fits a row; the armed
/// verb's words come last.
fn pack(
    width: f32,
    states: &[(State, f32)],
    safety: Option<[(screens::signals::SafetyLook, f32); 3]>,
    verb: Option<f32>,
) -> Vec<Vec<(State, f32)>> {
    let mut rows: Vec<Vec<(State, f32)>> = Vec::new();
    let used = |row: &[(State, f32)]| row.iter().map(|(_, w)| w + space::S6).sum::<f32>();
    // An item wider than a row has the row: a mix state cuts its name.
    let put = |rows: &mut Vec<Vec<(State, f32)>>, (state, w): (State, f32)| {
        let item = (state, w.min(width));
        match rows.last_mut() {
            Some(row) if used(row) + item.1 <= width => row.push(item),
            _ => rows.push(vec![item]),
        }
    };
    for state in states {
        put(&mut rows, *state);
    }
    if let Some(looks) = safety {
        let room = rows.last().map_or(width, |row| width - used(row));
        let look = (looks.iter())
            .find(|(_, w)| *w <= room)
            .or_else(|| looks.iter().find(|(_, w)| *w <= width))
            .unwrap_or(&looks[2]);
        put(&mut rows, (State::Safety(look.0), look.1));
    }
    if let Some(verb) = verb {
        put(&mut rows, (State::Verb, verb));
    }
    rows
}

/// The states that show: a selection of many, a mix, a group mix, a spill.
/// A mix client has none: its mix names itself.
fn state_items(cx: &Cx<'_>) -> Vec<State> {
    if matches!(cx.mirror.access(), lambda_protocol::Access::Mix(_)) {
        return Vec::new();
    }
    let view = &cx.view;
    let show = cx.mirror.show();
    let mut items = Vec::new();
    if view.selection().len() > 1 {
        items.push(State::Selection);
    }
    if view
        .mix
        .is_some_and(|mix| show.is_some_and(|show| show.strip(mix).is_ok()))
    {
        items.push(State::Mix);
    }
    if (view.group_mix).is_some_and(|group| show.is_some_and(|show| show.group_name(group).is_ok()))
    {
        items.push(State::GroupMix);
    }
    if (view.spill).is_some_and(|spill| show.is_some_and(|show| show.dca(spill.dca).is_ok())) {
        items.push(State::Spill);
    }
    items
}

/// The label, hint, colour and exit of a mix state, as [`mix_state`]
/// shows it.
fn state_words(cx: &Cx<'_>, state: State) -> Option<(String, String, Color32, &'static str)> {
    let show = cx.mirror.show()?;
    match state {
        State::Selection => {
            let selection = cx.view.selection();
            let groups = (selection.iter())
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
            let hint = "A fader, Mute, solo or send change on one selected strip goes to all \
                        of them. Esc or Clear keeps only the primary strip.";
            Some((label, hint.to_owned(), Token::Accent.color(), "Clear"))
        }
        State::Mix => {
            let mix = cx.view.mix?;
            let strip = show.strip(mix).ok()?;
            let name = strip.name();
            let hint = match mix {
                StripRef::Bus(_) => {
                    format!("The faders set the sends to {name}. Esc ends the mix.")
                }
                StripRef::Channel(_) => {
                    format!("The bus faders set the sends of {name}. Esc ends the mix.")
                }
            };
            Some((
                format!("Mix · {name}"),
                hint,
                rail_colour(strip.colour()),
                "End mix",
            ))
        }
        State::GroupMix => {
            let group = cx.view.group_mix?;
            let name = show.group_name(group).ok()?;
            let hint = format!(
                "A click on a strip's Member switch adds it to {name} or removes it. Esc ends the mix."
            );
            let colour = crate::screens::mixer::group_colour(show, group);
            Some((format!("Mix · {name}"), hint, colour, "End mix"))
        }
        State::Spill => {
            let spill = cx.view.spill?;
            let name = show.dca(spill.dca).ok()?.name.as_str();
            let hint = format!(
                "The columns show the members of {name}. Page Up and Page Down step its pages. \
                 Esc ends the spill."
            );
            let colour = screens::mixer::group_colour(show, GroupRef::Dca(spill.dca));
            Some((format!("Spill · {name}"), hint, colour, "End spill"))
        }
        State::Safety(_) | State::Verb => None,
    }
}

/// The width of `state` as [`draw_state`] lays it out.
fn state_width(ui: &Ui, cx: &Cx<'_>, state: State) -> f32 {
    match state {
        State::Safety(look) => screens::signals::safety_widths(ui, cx.mirror)
            .and_then(|widths| widths.iter().find(|(l, _)| *l == look).map(|(_, w)| *w))
            .unwrap_or(0.0),
        State::Verb => verb_words_galley(ui, cx).map_or(0.0, |words| words.size().x),
        _ => state_words(cx, state).map_or(0.0, |(label, _, _, end)| {
            let label = galley(ui, &label, Role::Strong, Token::Text, f32::INFINITY);
            let boxed = MIX_PAD * 2.0 + DOT + space::S6 + label.size().x;
            let link =
                if state == State::Selection && screens::gang::selected_channels(cx).len() >= 2 {
                    space::S6 + theme::widgets::action_width(ui, screens::gang::LINK)
                } else {
                    0.0
                };
            boxed + space::S6 + theme::widgets::toggle_width(ui, end) + link
        }),
    }
}

/// Draws `state` from the left of `ui`.
fn draw_state(ui: &mut Ui, cx: &mut Cx<'_>, state: State) {
    match state {
        State::Safety(look) => screens::signals::safety_row(ui, cx, look),
        State::Verb => verb_words(ui, cx),
        _ => {
            let Some((label, hint, colour, end)) = state_words(cx, state) else {
                return;
            };
            if mix_state(ui, &label, &hint, colour, end) {
                match state {
                    State::Selection => {
                        cx.view.clear_extra();
                    }
                    State::Mix => cx.view.mix = None,
                    State::GroupMix => cx.view.group_mix = None,
                    _ => {
                        cx.view.end_spill();
                    }
                }
            }
            if state == State::Selection {
                screens::gang::link_selection(ui, cx);
            }
        }
    }
}

/// The show's counts: `· 40 channels · 11 buses`.
fn counts(show: &lambda_model::Show) -> String {
    let count = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    format!(
        "· {} · {}",
        count(show.channels.len(), "channel", "channels"),
        count(show.buses.len(), "bus", "buses")
    )
}

/// The width of Copy, Paste and Reset, and of the soft key bar's switch
/// when it folds, as [`verbs`] and [`screens::softkeys::fold_switch`] lay
/// them out.
fn verbs_width(ui: &Ui, cx: &Cx<'_>) -> f32 {
    let verbs = (Verb::ALL.iter())
        .map(|verb| theme::widgets::toggle_width(ui, verb.label()) + space::S4)
        .sum::<f32>()
        - space::S4;
    let keys = cx
        .mirror
        .show()
        .is_some_and(|show| !show.soft_keys.is_empty());
    if keys && screens::softkeys::folded(ui.ctx()) {
        verbs + space::S4 + theme::widgets::toggle_width(ui, "Soft keys")
    } else {
        verbs
    }
}

/// The width of the clipboard's words and "Soft keys…" (with no soft key
/// yet), as [`left_group`] lays them out.
fn words_width(ui: &Ui, cx: &Cx<'_>) -> f32 {
    let words = (verb_words_galley(ui, cx).filter(|_| cx.view.verb.is_none()))
        .map_or(0.0, |words| words.size().x);
    let entry = cx
        .mirror
        .show()
        .is_some_and(|show| show.soft_keys.is_empty());
    match (words > 0.0, entry) {
        (_, false) => words,
        (false, true) => theme::widgets::toggle_width(ui, "Soft keys…"),
        (true, true) => words + GAP + theme::widgets::toggle_width(ui, "Soft keys…"),
    }
}

/// The width of the engine pill, the Screen button and the readouts that
/// warn. A `short` pill leaves out the engine kind.
fn status_width(ui: &Ui, mirror: &Mirror, link: LinkState, short: bool) -> f32 {
    let (_, engine) = engine_state(mirror, link, short);
    let pill = galley(ui, &engine, Role::Body, Token::Text, 240.0).size().x
        + space::S10 * 2.0
        + DOT
        + space::S6;
    warnings(mirror)
        .iter()
        .map(|(label, value, _)| readout_width(ui, label, value) + space::S12)
        .sum::<f32>()
        + pill
        + space::S12
        + theme::widgets::toggle_width(ui, SCREEN)
}

/// The label of the button that opens the Screen panel.
const SCREEN: &str = "Screen";

/// The engine readouts that warn (a DSP load from 85 %, a miss, an
/// underrun, a waiting transaction): they stay in the top bar. Every
/// reading is in the Screen panel.
fn warnings(mirror: &Mirror) -> Vec<(&'static str, String, Token)> {
    let mut cells = readouts(mirror);
    cells.retain(|(.., token)| *token == Token::Warn);
    cells
}

/// The top bar's first row at the left, from the left: λ, the wordmark,
/// the show and its counts, the tabs or the screen menu, the take's mark,
/// the states, Copy, Paste and Reset, the clipboard's words, the scene
/// reading.
/// Each part has the room that [`Bar`] measured for it, so a part never
/// pushes another out of the bar.
fn left_group(ui: &mut Ui, cx: &mut Cx<'_>, screens: &[Screen], bar: &Bar) {
    let row = ui.max_rect();
    let mut x = row.left();
    let fold = bar.fold;
    let mut place = |ui: &mut Ui, width: f32| -> Option<Ui> {
        if width <= 0.0 {
            return None;
        }
        let rect = Rect::from_min_max(Pos2::new(x, row.top()), Pos2::new(x + width, row.bottom()));
        x += width + GAP;
        let mut part = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        part.set_clip_rect(rect.intersect(ui.clip_rect()));
        part.spacing_mut().item_spacing.x = space::S6;
        Some(part)
    };
    if let Some(mut part) = place(ui, bar.lambda) {
        text(&mut part, "λ", Role::Wordmark, Token::Accent);
    }
    // A take that runs: its dot and time, always in the first row.
    if fold < Fold::Wordmark
        && let Some(mut part) = place(ui, bar.wordmark)
    {
        text(&mut part, "Lambda", Role::Wordmark, Token::Text);
    }
    if let Some(show) = cx.mirror.show() {
        if fold < Fold::Tabs
            && let Some(mut part) = place(ui, bar.show)
        {
            text(&mut part, &show.name, Role::Body, Token::Text);
        }
        if fold < Fold::Counts
            && let Some(mut part) = place(ui, bar.counts)
        {
            text(&mut part, counts(show), Role::Body, Token::Dim);
        }
    }
    if fold < Fold::Tabs {
        if let Some(mut part) = place(ui, bar.tabs) {
            let labels: Vec<&str> = screens.iter().map(|screen| screen.label()).collect();
            let selected = (screens.iter())
                .position(|screen| *screen == cx.view.screen)
                .unwrap_or(0);
            if let Some(screen) = tabs(&mut part, &labels, selected).and_then(|i| screens.get(i)) {
                cx.view.screen = *screen;
                cx.view.overlay = None;
            }
        }
    } else if let Some(mut part) = place(ui, bar.menu) {
        screen_menu(&mut part, cx, screens, fold == Fold::Verbs);
    }
    // A take that runs: its dot and time, always in the first row.
    let mark = bar.mark[usize::from(fold >= Fold::StatesBelow)];
    if let Some(mut part) = place(ui, mark) {
        screens::recorder::mark(&mut part, cx, fold >= Fold::StatesBelow);
    }
    if fold < Fold::StatesBelow
        && let Some(mut part) = place(ui, bar.states)
    {
        for (state, _) in &bar.inline {
            draw_state(&mut part, cx, *state);
        }
    }
    if fold < Fold::Verbs
        && let Some(mut part) = place(ui, bar.verbs)
    {
        verbs(&mut part, cx);
        screens::softkeys::fold_switch(&mut part, cx);
    }
    if fold < Fold::Words
        && let Some(mut part) = place(ui, bar.words)
    {
        // An armed verb's words are a state; here the clipboard's.
        if cx.view.verb.is_none() && verb_words_galley(&part, cx).is_some() {
            verb_words(&mut part, cx);
            part.add_space(GAP - space::S6);
        }
        if cx
            .mirror
            .show()
            .is_some_and(|show| show.soft_keys.is_empty())
        {
            screens::softkeys::entry(&mut part, cx);
        }
    }
    if fold < Fold::Scenes
        && let Some(mut part) = place(ui, bar.scenes)
    {
        scene_reading(&mut part, cx);
    }
}

/// The width of the scene reading ([`scene_reading`]); 0 when the show has
/// no scene.
fn scene_reading_width(ui: &Ui, cx: &Cx<'_>) -> f32 {
    scene_galleys(ui, cx).map_or(0.0, |(_, galleys, gap)| {
        galleys.iter().map(|galley| galley.size().x).sum::<f32>() + gap.size().x + space::S6 * 2.0
    })
}

/// The words of the scene reading, laid out: `Last …` and `Next …`, and
/// the gap between them.
#[allow(clippy::type_complexity, reason = "two parts and their gap")]
fn scene_galleys(
    ui: &Ui,
    cx: &Cx<'_>,
) -> Option<([String; 2], [Arc<egui::Galley>; 2], Arc<egui::Galley>)> {
    const NAME: f32 = 120.0;
    let show = cx.mirror.show().filter(|show| !show.scenes.is_empty())?;
    let part = |word: &str, scene: Option<lambda_model::SceneId>| {
        let scene = scene.and_then(|id| show.scene(id).ok());
        scene.map_or_else(
            || format!("{word} –"),
            |scene| format!("{word} {} {}", scene.number, scene.name),
        )
    };
    let parts = [
        part("Last", show.pointers.last),
        part("Next", show.pointers.next),
    ];
    let galleys = (parts.clone()).map(|text| galley(ui, text, Role::Body, Token::Text, NAME));
    let gap = galley(ui, " · ", Role::Body, Token::Dim, f32::INFINITY);
    Some((parts, galleys, gap))
}

/// Where the show is in its scene list: `Last 11 Intro · Next 12 Interval`
/// (`Last –` before a recall, `Next –` with no next scene), each name cut
/// with an ellipsis. A click opens the Scenes screen. A show with no scene
/// has none.
fn scene_reading(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some((parts, galleys, gap)) = scene_galleys(ui, cx) else {
        return;
    };
    let pad = space::S6;
    let height = ROW;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(scene_reading_width(ui, cx), height),
        Sense::click(),
    );
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, radius::SMALL, Token::HoverFill.color());
    }
    let mut left = rect.left() + pad;
    let [first, second] = galleys;
    for (galley, token) in [
        (first, Token::Text),
        (gap, Token::Dim),
        (second, Token::Text),
    ] {
        let size = galley.size();
        let top = rect.center().y - size.y / 2.0;
        ui.painter()
            .galley(Pos2::new(left, top), galley, token.color());
        left += size.x;
    }
    focus_outline(ui, &response, rect);
    let words = parts.join(" · ");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &words));
    if response.hint(format!("{words}. Open Scenes")).clicked() {
        cx.view.screen = Screen::Scenes;
        cx.view.overlay = None;
    }
}

/// The menu in place of the tabs: the screen's name, which opens the list
/// of screens; with `verbs`, Copy, Paste and Reset under it.
fn screen_menu(ui: &mut Ui, cx: &mut Cx<'_>, screens: &[Screen], verbs_in: bool) {
    let label = format!("{}…", cx.view.screen.label());
    let response = toggle(ui, &label, true, false, Token::Text, None).hint("Screens");
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(160.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        for screen in screens {
            let current = *screen == cx.view.screen;
            if list_row(ui, screen.label(), "", current, true).clicked() {
                cx.view.screen = *screen;
                cx.view.overlay = None;
            }
        }
        if verbs_in {
            ui.add_space(space::S8);
            ui.horizontal(|ui| verbs(ui, cx));
            ui.add_space(space::S4);
            ui.horizontal(|ui| screens::softkeys::fold_switch(ui, cx));
        }
    });
}

/// The top bar: the first row's left part ([`left_group`]); at the right
/// the readouts that warn, the engine pill and, at the right end, Screen,
/// which opens the Screen panel ([`screens::screen`]). Under the first
/// row, the rows of states that [`Bar`] packed.
fn top_bar(ui: &mut Ui, cx: &mut Cx<'_>, link: LinkState, screens: &[Screen], bar: &Bar) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    let inner = rect.shrink2(Vec2::new(space::S12, 0.0));
    let first = Rect::from_min_size(inner.min, Vec2::new(inner.width(), TOP_BAR));
    let short = bar.fold == Fold::Verbs;
    let status = status_width(ui, cx.mirror, link, short);
    let left_rect = Rect::from_min_max(
        first.min,
        Pos2::new(
            (first.right() - status - GAP * 2.0).max(first.left()),
            first.bottom(),
        ),
    );
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(left_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    left.set_clip_rect(left_rect.intersect(ui.clip_rect()));
    left_group(&mut left, cx, screens, bar);
    // The readouts take what the left part leaves.
    let used = (left_rect.left() + bar.used(bar.fold)).min(left_rect.right());
    let right_rect = Rect::from_min_max(Pos2::new(used + GAP * 2.0, first.top()), first.max);
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(right_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.set_clip_rect(right_rect.intersect(ui.clip_rect()));
    right.spacing_mut().item_spacing.x = space::S12;
    let open = matches!(cx.view.overlay, Some((Overlay::Screen, _)));
    let screen = toggle(&mut right, SCREEN, true, open, Token::Accent, None)
        .hint("The display scale, the lock, and the engine's readings");
    if screen.clicked() {
        cx.view.overlay = (!open).then(|| {
            let at = Pos2::new(screen.rect.right(), screen.rect.bottom() + space::S4);
            (Overlay::Screen, at)
        });
    }
    let (dot, engine) = engine_state(cx.mirror, link, short);
    let hint = engine_state(cx.mirror, link, false).1;
    pill(&mut right, dot, &engine).hint(hint);
    for (label, value, token) in warnings(cx.mirror).into_iter().rev() {
        readout(&mut right, label, &value, token);
    }
    let height = CONTROL + space::S8;
    for (index, items) in (0u8..).zip(&bar.rows) {
        let top = first.bottom() + f32::from(index) * height;
        let row_rect = Rect::from_min_size(
            Pos2::new(inner.left(), top),
            Vec2::new(inner.width(), height),
        );
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(row_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        row.set_clip_rect(row_rect.intersect(ui.clip_rect()));
        row.spacing_mut().item_spacing.x = space::S6;
        for (state, _) in items {
            draw_state(&mut row, cx, *state);
        }
    }
    ui.allocate_rect(rect, Sense::hover());
}

/// The inner padding of a [`mix_state`] box.
const MIX_PAD: f32 = space::S10;

/// The active mix or the spill in the top bar: a box in the colour of its
/// strip or group with `label`, then `end`. The mixer's faders or columns
/// then mean something else, so it must not be missed. Returns true when
/// the operator ends it.
fn mix_state(ui: &mut Ui, label: &str, hint: &str, colour: Color32, end: &str) -> bool {
    let pad = MIX_PAD;
    // The exit keeps its whole width; the name takes the rest, cut with an
    // ellipsis when it must be.
    let room = ui.available_width()
        - theme::widgets::toggle_width(ui, end)
        - space::S6
        - (pad * 2.0 + DOT + space::S6);
    let text_galley = galley(ui, label, Role::Strong, Token::Text, f32::INFINITY);
    let text_width = text_galley.size().x.min(room.max(0.0));
    let size = Vec2::new(pad * 2.0 + DOT + space::S6 + text_width, CONTROL);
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
        text_width,
    );
    response
        .hint(hint)
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    toggle(ui, end, true, false, Token::Text, None)
        .hint("Esc also ends it")
        .clicked()
}

/// Copy, Paste and Reset. A click arms a verb; a second click, or Esc,
/// disarms it. Paste needs a clipboard.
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
            .hint(hint)
            .clicked()
        {
            cx.view.verb = if on { None } else { Some(verb) };
        }
    }
}

/// The armed verb or the clipboard in words, laid out; `None` with
/// neither.
fn verb_words_galley(ui: &Ui, cx: &Cx<'_>) -> Option<Arc<egui::Galley>> {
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
        (_, None) => return None,
    };
    Some(galley(ui, &words, Role::Body, token, 300.0))
}

/// The armed verb or the clipboard in words ([`verb_words_galley`]).
fn verb_words(ui: &mut Ui, cx: &Cx<'_>) {
    let Some(words) = verb_words_galley(ui, cx) else {
        return;
    };
    let token = if cx.view.verb.is_some() {
        Token::Text
    } else {
        Token::Dim
    };
    let (rect, response) = ui.allocate_exact_size(words.size(), Sense::hover());
    let full = words.job.text.clone();
    ui.painter().galley(rect.min, words, token.color());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &full));
}

/// The engine pill: a dot and the engine's kind and state; `short` leaves
/// out the kind.
fn engine_state(mirror: &Mirror, link: LinkState, short: bool) -> (Token, String) {
    match link {
        LinkState::Connected if mirror.hello().is_some() => {
            let kind = match mirror.capabilities().map(|caps| caps.kind) {
                Some(EngineKind::Qubit) => "Qubit",
                _ => "PC",
            };
            let words = if short {
                "Online".to_owned()
            } else {
                format!("{kind} · Online")
            };
            (Token::Success, words)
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
pub(crate) fn readout(ui: &mut Ui, label: &str, value: &str, token: Token) {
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
pub(crate) fn readouts(mirror: &Mirror) -> Vec<(&'static str, String, Token)> {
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
