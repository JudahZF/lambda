//! Structural edits and committed changes.
//!
//! Structural edits go in a transaction and need engine admission. The
//! model applies them deterministically: the engine broadcasts committed
//! changes, and every client replays them on its own copy of the show.

use lambda_catalogue::{BusFormat, SampleRate, Width};
use minicbor::{Decode, Encode};

use crate::aes67::{Aes67Receive, Aes67Send, ReceiveDelay};
use crate::automix::{AutomixGroup, AutomixMode};
use crate::control::{MidiAction, MidiMap, OscSettings};
use crate::cue::{CueId, CueSource};
use crate::cues::CueList;
use crate::error::ModelError;
use crate::fx::{FxInstance, KeySource, PluginFx, PluginState};
use crate::gang::Gang;
use crate::groups::{Dca, MuteGroup, SoloMode};
use crate::id::{
    AlignmentGroupId, AutomixGroupId, BusId, ChannelId, CueListId, DcaId, FxId, GangId, GroupRef,
    LayerId, MuteGroupId, ObjectRef, PreampId, RendererId, SceneId, SoftKeyId, StreamId, StripRef,
    TemplateId,
};
use crate::layer::{Layer, LayerItem, LayerSize, MainColumn};
use crate::loudness::{LoudnessMarks, LoudnessTap};
use crate::param::{BusParam, ChannelParam, ParamRef, ParamSet, SendParam};
use crate::patch::{AlignmentGroup, InputPatch, IoChannel, OutputPatch, OutputSource};
use crate::preamp::{Preamp, PreampTarget, PreampValue};
use crate::renderer::{ChannelObject, Renderer};
use crate::scene::{RecallScope, Scene, ScenePointers, StripSet};
use crate::scene_actions::OscTarget;
use crate::show::{ClockSource, Show};
use crate::signals::Signal;
use crate::softkey::{SoftKey, SoftKeyAction};
use crate::soundcheck::KeptSource;
use crate::strip::{
    Bus, BusProfile, BusSend, Channel, Colour, PreFaderPoint, SourceSide, Strip, channel_count,
    format_channels,
};
use crate::template::ChannelTemplate;

/// One insert position of a strip. CDDL `insert-slot`: `[strip, index]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct InsertSlot {
    /// The strip.
    #[n(0)]
    pub strip: StripRef,
    /// The 0-based position in signal order.
    #[n(1)]
    pub index: u8,
}

/// A structural edit. CDDL `edit`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum Edit {
    /// Adds a channel at position `at` of the channel order.
    #[n(0)]
    AddChannel {
        /// The channel, with [`crate::STRIP_INSERTS`] insert positions.
        #[n(0)]
        channel: Channel,
        /// The position, 0 to the channel count.
        #[n(1)]
        at: u32,
    },
    /// Removes a channel, its FX instances, its patch and every reference
    /// to them in scenes, safes and the MIDI map.
    #[n(1)]
    RemoveChannel(#[n(0)] ChannelId),
    /// Moves a channel to position `to` of the channel order.
    #[n(2)]
    MoveChannel {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// The new position, below the channel count.
        #[n(1)]
        to: u32,
    },
    /// Adds a bus at position `at` of the bus order.
    #[n(3)]
    AddBus {
        /// The bus.
        #[n(0)]
        bus: Bus,
        /// The position, 0 to the bus count.
        #[n(1)]
        at: u32,
    },
    /// Removes a bus, its FX instances, every send to it, its patch, and
    /// every reference to them in the cue bus, scenes, safes, the MIDI
    /// map and the destinations of the generator and talkback.
    #[n(4)]
    RemoveBus(#[n(0)] BusId),
    /// Moves a bus to position `to` of the bus order.
    #[n(5)]
    MoveBus {
        /// The bus.
        #[n(0)]
        bus: BusId,
        /// The new position, below the bus count.
        #[n(1)]
        to: u32,
    },
    /// Renames a strip.
    #[n(6)]
    RenameStrip {
        /// The strip.
        #[n(0)]
        strip: StripRef,
        /// The new name.
        #[n(1)]
        name: String,
    },
    /// Sets the colour of a strip.
    #[n(7)]
    SetColour {
        /// The strip.
        #[n(0)]
        strip: StripRef,
        /// The new colour.
        #[n(1)]
        colour: Colour,
    },
    /// Renames the show.
    #[n(8)]
    RenameShow(#[n(0)] String),
    /// Creates an FX instance in an empty insert position.
    #[n(9)]
    CreateFx {
        /// The instance. Its width must equal the strip's width.
        #[n(0)]
        fx: FxInstance,
        /// The position.
        #[n(1)]
        slot: InsertSlot,
    },
    /// Removes an FX instance and every reference to it in scenes and the
    /// MIDI map.
    #[n(10)]
    RemoveFx(#[n(0)] FxId),
    /// Moves an FX instance to an insert position, on the same strip or
    /// another strip of the same width. It keeps its state. If the position
    /// holds an FX, the two swap: that FX takes the position that the moved
    /// one leaves.
    #[n(11)]
    MoveFx {
        /// The instance.
        #[n(0)]
        fx: FxId,
        /// The new position.
        #[n(1)]
        slot: InsertSlot,
    },
    /// Adds a send from a strip to a bus.
    #[n(12)]
    AddSend {
        /// The sending strip.
        #[n(0)]
        from: StripRef,
        /// The send.
        #[n(1)]
        send: BusSend,
    },
    /// Removes the send from a strip to a bus, and every reference to it
    /// in scenes and the MIDI map.
    #[n(13)]
    RemoveSend {
        /// The sending strip.
        #[n(0)]
        from: StripRef,
        /// The bus.
        #[n(1)]
        to: BusId,
    },
    /// Sets the input profile of a bus.
    #[n(14)]
    SetBusProfile {
        /// The bus.
        #[n(0)]
        bus: BusId,
        /// The new profile.
        #[n(1)]
        profile: BusProfile,
    },
    /// Patches a channel side. Replaces the earlier patch of that side.
    #[n(15)]
    PatchInput(#[n(0)] InputPatch),
    /// Removes the patch of a channel side, if there is one.
    #[n(16)]
    UnpatchInput {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// The side.
        #[n(1)]
        side: SourceSide,
    },
    /// Patches a source to outputs. Removes every earlier output patch that
    /// uses one of the same output channels. A patch that names no group
    /// and replaces the entry at the same first output keeps that entry's
    /// alignment group (the group belongs to the output); `SetOutputGroup`
    /// moves it.
    #[n(17)]
    PatchOutput(#[n(0)] OutputPatch),
    /// Removes the output patch that feeds this output channel, if there is
    /// one.
    #[n(18)]
    UnpatchOutput(#[n(0)] IoChannel),
    /// Sets what a cue bus carries when no strip is soloed. Cue A is
    /// `[19, source]` in the document, as before Cue B.
    #[n(19)]
    SetCueSource(
        #[n(0)] CueSource,
        #[cbor(n(1), skip_if = "crate::cue::is_cue_a")] CueId,
    ),
    /// Sets the system rate.
    #[n(20)]
    SetRate(#[cbor(n(0), with = "crate::cbor::rate")] SampleRate),
    /// Sets the clock source.
    #[n(21)]
    SetClock(#[n(0)] ClockSource),
    /// Adds a channel template, or replaces the one with the same ID.
    #[n(22)]
    PutTemplate(#[n(0)] ChannelTemplate),
    /// Removes a channel template.
    #[n(23)]
    RemoveTemplate(#[n(0)] TemplateId),
    /// Adds a scene, or replaces the one with the same ID. The scope and
    /// the values of a locked scene cannot change.
    #[n(24)]
    PutScene(#[n(0)] Scene),
    /// Removes a scene, the MIDI bindings that recall it and the scene
    /// pointers to it. A locked scene cannot be removed.
    #[n(25)]
    RemoveScene(#[n(0)] SceneId),
    /// Sets the recall safes.
    #[n(26)]
    SetSafes(#[n(0)] RecallScope),
    /// Replaces the MIDI map.
    #[n(27)]
    SetMidiMap(#[n(0)] MidiMap),
    /// Sets the OSC settings.
    #[n(28)]
    SetOsc(#[n(0)] OscSettings),
    /// Adds an AES67 receive, or replaces the one with the same ID.
    #[n(29)]
    PutReceive(#[n(0)] Aes67Receive),
    /// Adds an AES67 send, or replaces the one with the same ID.
    #[n(30)]
    PutSend(#[n(0)] Aes67Send),
    /// Removes an AES67 receive or send.
    #[n(31)]
    RemoveStream(#[n(0)] StreamId),
    /// Sets the AES67 receive delay.
    #[n(32)]
    SetReceiveDelay(#[n(0)] ReceiveDelay),
    /// Replaces the state blob of a plug-in instance, for example to load
    /// a preset. The engine sends it to the plug-in.
    #[n(33)]
    SetPluginState {
        /// The plug-in instance.
        #[n(0)]
        fx: FxId,
        /// The new state, by reference on the wire. The engine must have
        /// its bytes: from the show, a preset, or an upload.
        #[n(1)]
        state: PluginState,
    },
    /// Sets the latency reserve of a plug-in instance. This changes the
    /// declared latency of its rack.
    #[n(34)]
    SetLatencyReserve {
        /// The plug-in instance.
        #[n(0)]
        fx: FxId,
        /// The reserve in frames.
        #[n(1)]
        frames: u32,
    },
    /// Adds a layer at the end, or replaces the one with the same ID.
    #[n(35)]
    PutLayer(#[n(0)] Layer),
    /// Removes a layer.
    #[n(36)]
    RemoveLayer(#[n(0)] LayerId),
    /// Moves a layer to position `to` of the layer order.
    #[n(37)]
    MoveLayer {
        /// The layer.
        #[n(0)]
        layer: LayerId,
        /// The new position.
        #[n(1)]
        to: u32,
    },
    /// Sets the number of columns that a surface shows of a layer.
    #[n(38)]
    SetLayerSize(#[n(0)] LayerSize),
    /// Makes a channel or a bus mono or stereo. The strip keeps its ID, its
    /// values, its sends and its place in scenes, safes, the MIDI map and
    /// the layers. Each of its FX instances gets the new width and keeps
    /// its ID, values and bypass. To mono, the strip's stereo-only values
    /// go back to their defaults, and every reference to them goes. The
    /// patch does not move: the show must validate at the new width. The
    /// same width changes nothing.
    #[n(39)]
    SetWidth {
        /// The strip.
        #[n(0)]
        strip: StripRef,
        /// The new width.
        #[cbor(n(1), with = "crate::cbor::width")]
        width: Width,
    },
    /// Sets the format of a bus: mono, stereo, LCR or a surround format
    /// (`spec/dsp/base.md`, "Bus formats"). The bus keeps its ID, its
    /// values, its sends and its place in scenes, safes, the MIDI map and
    /// the layers; each of its FX instances gets the format's kernel width.
    /// The values that the new format does not have go back to their
    /// defaults, and every reference to them goes (the right polarity off
    /// stereo, follow pan on mono, the surround values of the sends to the
    /// bus off a surround format). The patch does not move: the show must
    /// validate in the new format. A structure change: a new plan with the
    /// strip fade. The same format changes nothing.
    #[n(113)]
    SetBusFormat {
        /// The bus.
        #[n(0)]
        bus: BusId,
        /// The new format.
        #[cbor(n(1), with = "crate::cbor::bus_format")]
        format: BusFormat,
    },
    /// Sets where a bus takes its pre-fader sources. It changes the
    /// buffers and the compensation of the bus's sources.
    #[n(40)]
    SetPreFaderPoint {
        /// The bus.
        #[n(0)]
        bus: BusId,
        /// The new point.
        #[n(1)]
        point: PreFaderPoint,
    },
    /// Sets the scene pointers. The engine sends it after a recall, Go,
    /// Undo, Next, Previous and `SetNext`; it needs no new DSP plan.
    #[n(45)]
    SetScenePointers(#[n(0)] ScenePointers),
    /// Adds a DCA group at position `at` of the DCA order.
    #[n(48)]
    AddDca {
        /// The group.
        #[n(0)]
        dca: Dca,
        /// The position, 0 to the DCA count.
        #[n(1)]
        at: u32,
    },
    /// Adds a mute group at position `at` of the mute group order.
    #[n(49)]
    AddMuteGroup {
        /// The group.
        #[n(0)]
        group: MuteGroup,
        /// The position, 0 to the mute group count.
        #[n(1)]
        at: u32,
    },
    /// Removes a DCA group or a mute group, and every reference to it in
    /// scenes, the MIDI map and the layers.
    #[n(50)]
    RemoveGroup(#[n(0)] GroupRef),
    /// Moves a group to position `to` of the order of its kind.
    #[n(51)]
    MoveGroup {
        /// The group.
        #[n(0)]
        group: GroupRef,
        /// The new position, below the count of its kind.
        #[n(1)]
        to: u32,
    },
    /// Makes a strip a member of a group, or not. A strip that already is
    /// (or is not) a member stays so.
    #[n(52)]
    SetMember {
        /// The group.
        #[n(0)]
        group: GroupRef,
        /// The strip.
        #[n(1)]
        strip: StripRef,
        /// True to add, false to remove.
        #[n(2)]
        member: bool,
    },
    /// Renames a group.
    #[n(53)]
    RenameGroup {
        /// The group.
        #[n(0)]
        group: GroupRef,
        /// The new name.
        #[n(1)]
        name: String,
    },
    /// Sets the colour of a DCA group.
    #[n(54)]
    SetDcaColour {
        /// The group.
        #[n(0)]
        dca: DcaId,
        /// The new colour.
        #[n(1)]
        colour: Colour,
    },
    /// Sets the solo mode of a cue bus. Cue A is `[55, mode]`, as before
    /// Cue B.
    #[n(55)]
    SetSoloMode(
        #[n(0)] SoloMode,
        #[cbor(n(1), skip_if = "crate::cue::is_cue_a")] CueId,
    ),
    /// Sets the side-chain key of an FX instance, or clears it (`None`:
    /// the instance keys from its own input). A new plan.
    #[n(56)]
    SetKey {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// The key.
        #[n(1)]
        key: Option<KeySource>,
    },
    /// Puts a soft key at position `at` of the soft key order: a new key,
    /// or the key with the same ID, which leaves its old place.
    #[n(58)]
    PutSoftKey {
        /// The key.
        #[n(0)]
        key: SoftKey,
        /// The position, 0 to the count of the other keys.
        #[n(1)]
        at: u32,
    },
    /// Removes a soft key.
    #[n(59)]
    RemoveSoftKey(#[n(0)] SoftKeyId),
    /// Moves a soft key to position `to` of the soft key order.
    #[n(60)]
    MoveSoftKey {
        /// The key.
        #[n(0)]
        key: SoftKeyId,
        /// The new position, below the soft key count.
        #[n(1)]
        to: u32,
    },
    /// Makes a bus a destination of the generator or of talkback, or not.
    /// A bus that already is (or is not) one stays so. A new plan.
    #[n(61)]
    SetSignalBus {
        /// The generator or talkback.
        #[n(0)]
        signal: Signal,
        /// The bus.
        #[n(1)]
        bus: BusId,
        /// True to add, false to remove.
        #[n(2)]
        on: bool,
    },
    /// Sets the backend input of talkback, or none. A new plan.
    #[n(62)]
    SetTalkbackInput(#[n(0)] Option<IoChannel>),
    /// Sets whether the cue bus is dimmed while talkback is on. No new
    /// plan.
    #[n(63)]
    SetTalkbackDim(#[n(0)] bool),
    /// Disables an FX instance, or enables it. A disabled instance keeps
    /// its position and every setting; the plan treats its position as
    /// empty. A new plan: enabling can be refused by admission.
    #[n(68)]
    SetFxDisabled {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// True to disable, false to enable.
        #[n(1)]
        disabled: bool,
    },
    /// Copies the current values of an FX instance (bypass, parameters,
    /// plug-in values) into scenes. An empty list means every scene that
    /// is not locked; a named scene that is locked refuses the edit
    /// ([`ModelError::SceneLocked`]). Scopes do not change. No new plan.
    #[n(69)]
    UpdateFxInScenes {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// The scenes, or none for every scene that is not locked.
        #[n(1)]
        scenes: Vec<SceneId>,
    },
    /// Adds a metered tap at the end of the list, or removes it. A tap that
    /// already is (or is not) metered stays so. No new plan: the engine
    /// starts or ends the tap's meters.
    #[n(72)]
    SetLoudnessTap {
        /// The strip at a meter tap.
        #[n(0)]
        tap: LoudnessTap,
        /// True to add, false to remove.
        #[n(1)]
        on: bool,
    },
    /// Sets the loudness marks: the target and the true-peak limit. No new
    /// plan.
    #[n(73)]
    SetLoudnessMarks(#[n(0)] LoudnessMarks),
    /// Adds a preamp for a target that no preamp names. No new plan.
    #[n(90)]
    AddPreamp(#[n(0)] Preamp),
    /// Sets one value of a preamp. The owner's host pushes it to the
    /// device. No new plan.
    #[n(91)]
    SetPreamp {
        /// The preamp.
        #[n(0)]
        preamp: PreampId,
        /// The new value.
        #[n(1)]
        value: PreampValue,
    },
    /// Removes a preamp and its values in every scene. The device keeps
    /// its state. No new plan.
    #[n(92)]
    RemovePreamp(#[n(0)] PreampId),
    /// Adds an output alignment group at the end of the group order. A
    /// new plan (it changes no output until an output names it).
    #[n(80)]
    AddAlignmentGroup(#[n(0)] AlignmentGroup),
    /// Renames an alignment group. No new plan.
    #[n(81)]
    RenameAlignmentGroup {
        /// The group.
        #[n(0)]
        group: AlignmentGroupId,
        /// The new name.
        #[n(1)]
        name: String,
    },
    /// Removes an alignment group. The outputs that named it return to
    /// the default group. A new plan.
    #[n(82)]
    RemoveAlignmentGroup(#[n(0)] AlignmentGroupId),
    /// Puts the output patch entry that starts at `output` in an alignment
    /// group, or in the default group (`None`). A new plan.
    #[n(83)]
    SetOutputGroup {
        /// The first output channel of the entry.
        #[n(0)]
        output: IoChannel,
        /// The group, or `None` for the default group.
        #[n(1)]
        group: Option<AlignmentGroupId>,
    },
    /// Sets the fixed latency of an alignment group (`None`: the default
    /// group), in µs, or makes it automatic (`None`). A new plan.
    #[n(84)]
    SetGroupLatency {
        /// The group, or `None` for the default group.
        #[n(0)]
        group: Option<AlignmentGroupId>,
        /// The fixed latency in µs, or `None`: automatic.
        #[n(1)]
        fixed_us: Option<u32>,
    },
    /// Leaves the latency of an FX instance out of the alignment, or puts
    /// it back. The instance still delays its own audio. A new plan.
    #[n(85)]
    SetFxUncompensated {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// True to leave its latency out of the alignment.
        #[n(1)]
        uncompensated: bool,
    },
    /// Adds an object renderer at the end of the renderer list. No new
    /// plan.
    #[n(134)]
    AddRenderer(#[n(0)] Renderer),
    /// Replaces the renderer with the same ID: its name, protocol,
    /// address and port. Its objects stay. No new plan.
    #[n(135)]
    SetRenderer(#[n(0)] Renderer),
    /// Removes a renderer. Each channel that names one of its objects
    /// names none after it, and loses the parameters that it had only for
    /// the object (with their scene values, MIDI bindings and soft keys).
    /// No new plan: object positions drive no audio in Lambda.
    #[n(136)]
    RemoveRenderer(#[n(0)] RendererId),
    /// Sets or clears the renderer object of a channel. With an object the
    /// channel has the position parameters and the distance; without one
    /// it keeps the position parameters only while it sends to a surround
    /// bus. No new plan: object positions drive no audio in Lambda.
    #[n(137)]
    SetChannelObject {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// The object, or `None`.
        #[n(1)]
        object: Option<ChannelObject>,
    },
    /// Sets the engine inputs that a driver preamp feeds: the complete new
    /// list, each input once. Only a driver preamp has a link, and no two
    /// preamps link to one input. No new plan.
    #[n(147)]
    SetPreampLink {
        /// The preamp.
        #[n(0)]
        preamp: PreampId,
        /// The engine inputs; empty for none.
        #[n(1)]
        link: Vec<IoChannel>,
    },
    /// Moves a preamp to another target, for example a spare box in place
    /// of a broken one. Its ID, values, link and scene values stay. Refused
    /// when another preamp names the target, and for a link on a target
    /// that is not a driver's. No new plan.
    #[n(148)]
    MovePreamp {
        /// The preamp.
        #[n(0)]
        preamp: PreampId,
        /// The new target.
        #[n(1)]
        target: PreampTarget,
    },
    /// Adds an automix group at the end of the automix order. A new plan.
    #[n(149)]
    AddAutomixGroup(#[n(0)] AutomixGroup),
    /// Removes an automix group, and every reference to it and to its
    /// members' values in scenes, the MIDI map and the soft keys. Its
    /// members pass at unity again. A new plan.
    #[n(150)]
    RemoveAutomixGroup(#[n(0)] AutomixGroupId),
    /// Renames an automix group. No new plan.
    #[n(151)]
    RenameAutomixGroup {
        /// The group.
        #[n(0)]
        group: AutomixGroupId,
        /// The new name.
        #[n(1)]
        name: String,
    },
    /// Makes a channel a member of an automix group, or not. A channel in
    /// another group moves, with its weight and bypass; one that leaves
    /// loses them, and the references to them go. A channel that already is
    /// (or is not) a member stays so. A new plan.
    #[n(152)]
    SetAutomixMember {
        /// The group.
        #[n(0)]
        group: AutomixGroupId,
        /// The channel.
        #[n(1)]
        channel: ChannelId,
        /// True to add, false to remove.
        #[n(2)]
        member: bool,
    },
    /// Sets the external input of a cue bus: the first of two backend
    /// inputs, or none. A new plan.
    #[n(153)]
    SetCueExternal {
        /// The cue bus.
        #[n(0)]
        cue: CueId,
        /// The first input, or none.
        #[n(1)]
        input: Option<IoChannel>,
    },
    /// Makes a channel solo-safe, or not: solo in place never mutes a
    /// solo-safe channel. No new plan.
    #[n(154)]
    SetSoloSafe {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// True for solo-safe.
        #[n(1)]
        safe: bool,
    },
    /// Adds a gang at the end, or replaces the gang with its ID: its name,
    /// colour, members, links and suspension. No new plan.
    #[n(155)]
    PutGang(#[n(0)] Gang),
    /// Removes a gang. Its members stay as they are. No new plan.
    #[n(156)]
    RemoveGang(#[n(0)] GangId),
    /// Marks a channel to stay live in a virtual soundcheck, or not: Start
    /// leaves a channel that stays live on its source. No new plan.
    #[n(157)]
    SetStaysLive {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// True to stay live.
        #[n(1)]
        live: bool,
    },
    /// Turns the virtual soundcheck on, with the source of each channel
    /// from just before, or off. The engine makes it for
    /// `Request::Soundcheck`, with the source sets of the change. No new
    /// plan.
    #[n(158)]
    SetSoundcheck(#[n(0)] Option<Vec<KeptSource>>),
    /// Sets the mode of an automix group and its "Automix the monitor
    /// sends too" switch. A new plan; the members' strips fade for it.
    #[n(159)]
    SetAutomixSetup {
        /// The group.
        #[n(0)]
        group: AutomixGroupId,
        /// The mode.
        #[n(1)]
        mode: AutomixMode,
        /// True if the members' pre-fader taps have the automix gain.
        #[n(2)]
        monitors: bool,
    },
    /// Adds a cue list, at the end, or replaces the list with its ID. When
    /// it is the active list, the pointers keep only its cues and the next
    /// scene is the scene of the next cue. No new plan.
    #[n(160)]
    PutCueList(#[n(0)] CueList),
    /// Removes a cue list. When it is the active list, scene numbers lead
    /// again. No new plan.
    #[n(161)]
    RemoveCueList(#[n(0)] CueListId),
    /// Sets the OSC targets that scenes send to. A scene that sends to a
    /// target that is gone fails validation, so remove its send first. No
    /// new plan.
    #[n(162)]
    SetOscTargets(#[n(0)] Vec<OscTarget>),
    /// Sets the main section of surfaces ([`crate::Layers::main`]).
    /// `None` makes it automatic again. No new plan.
    #[n(163)]
    SetMainColumns(#[n(0)] Option<Vec<MainColumn>>),
}

/// A committed change, as the engine broadcasts it. CDDL `change`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum Change {
    /// A committed transaction.
    #[n(0)]
    Edits(#[n(0)] Vec<Edit>),
    /// Committed parameter sets, from a client, MIDI, OSC or a recall.
    #[n(1)]
    Sets(#[n(0)] Vec<ParamSet>),
    /// A new running show, for example after a show load.
    #[n(2)]
    Show(#[n(0)] Box<Show>),
    /// One operator action that changes structure and values: `edits`,
    /// then `sets` on the show after them, as one revision (a `Changes`
    /// request, a scene recall). It is structural, as `Edits`. A listener
    /// applies both or neither.
    #[n(3)]
    Combined {
        /// The committed edits.
        #[n(0)]
        edits: Vec<Edit>,
        /// The committed sets, after the edits.
        #[n(1)]
        sets: Vec<ParamSet>,
    },
}

/// An object, a send or a group of parameters that an edit removed.
#[derive(Clone, Copy)]
enum Gone {
    Strip(StripRef),
    Fx(FxId),
    Send(StripRef, BusId),
    Scene(SceneId),
    /// The stereo-only parameters of a strip that became mono, or of a bus
    /// that is no longer stereo (follow pan stays on a surround bus).
    StereoParams(StripRef),
    /// The right polarity of a bus that is no longer stereo.
    RightPolarity(BusId),
    /// The surround values of every send to a bus that is no longer a
    /// surround bus, or (true) only their LFE level.
    SurroundSends(BusId, bool),
    Group(GroupRef),
    AutomixGroup(AutomixGroupId),
    /// The automix values of a channel that left its group.
    AutomixMember(ChannelId),
}

/// True for a parameter that only a stereo channel has.
const fn stereo_only(param: ChannelParam) -> bool {
    matches!(
        param,
        ChannelParam::InvertRight | ChannelParam::StereoMode | ChannelParam::StereoWidth
    )
}

/// True for a parameter that only a stereo bus has.
const fn stereo_only_bus(param: BusParam) -> bool {
    matches!(param, BusParam::InvertRight | BusParam::FollowPan)
}

impl Gone {
    /// True if `target` refers to the removed object.
    fn hits(self, target: &ParamRef) -> bool {
        match (self, *target) {
            (Self::StereoParams(StripRef::Channel(gone)), ParamRef::Channel(id, param)) => {
                gone == id && stereo_only(param)
            }
            (Self::StereoParams(StripRef::Bus(gone)), ParamRef::Bus(id, param)) => {
                gone == id && stereo_only_bus(param)
            }
            (Self::SurroundSends(gone, lfe_only), ParamRef::Send { to, param, .. }) => {
                gone == to
                    && match param {
                        SendParam::Lfe => true,
                        SendParam::Level | SendParam::Pan | SendParam::Tap | SendParam::On => false,
                        _ => !lfe_only,
                    }
            }
            (
                Self::Strip(StripRef::Channel(gone)),
                ParamRef::Channel(id, _)
                | ParamRef::Send {
                    from: StripRef::Channel(id),
                    ..
                }
                | ParamRef::AutomixMember(id, _)
                | ParamRef::Preamp(id, _),
            )
            | (Self::AutomixMember(gone), ParamRef::AutomixMember(id, _)) => gone == id,
            (Self::Strip(StripRef::Bus(gone)), ParamRef::Bus(id, _))
            | (Self::RightPolarity(gone), ParamRef::Bus(id, BusParam::InvertRight)) => gone == id,
            (Self::Strip(StripRef::Bus(gone)), ParamRef::Send { from, to, .. }) => {
                from == StripRef::Bus(gone) || to == gone
            }
            (Self::Strip(gone), ParamRef::Solo(strip) | ParamRef::SoloB(strip)) => gone == strip,
            (
                Self::Fx(gone),
                ParamRef::Fx(id, _) | ParamRef::FxBypass(id) | ParamRef::Plugin(id, _),
            ) => gone == id,
            (Self::Send(gone_from, gone_to), ParamRef::Send { from, to, .. }) => {
                gone_from == from && gone_to == to
            }
            (Self::Group(GroupRef::Dca(gone)), ParamRef::DcaFader(id) | ParamRef::DcaMute(id)) => {
                gone == id
            }
            (Self::Group(GroupRef::Mute(gone)), ParamRef::MuteGroup(id)) => gone == id,
            (Self::AutomixGroup(gone), ParamRef::AutomixGroup(id, _)) => gone == id,
            _ => false,
        }
    }

    /// True if `action` refers to the removed object.
    fn hits_action(self, action: &MidiAction) -> bool {
        match (self, action) {
            (Self::Scene(gone), MidiAction::RecallScene(scene)) => gone == *scene,
            _ => action.target().is_some_and(|target| self.hits(&target)),
        }
    }
}

/// Inserts `item` at `at`, or fails if `at` is past the end.
fn insert_at<T>(list: &mut Vec<T>, at: u32, item: T) -> Result<(), ModelError> {
    let len = list.len();
    match usize::try_from(at) {
        Ok(index) if index <= len => {
            list.insert(index, item);
            Ok(())
        }
        _ => Err(ModelError::Position {
            index: at,
            len: u32::try_from(len).unwrap_or(u32::MAX),
        }),
    }
}

/// Moves the item at `from` to `to`, or fails if `to` is past the end.
fn move_to<T>(list: &mut Vec<T>, from: usize, to: u32) -> Result<(), ModelError> {
    let item = list.remove(from);
    insert_at(list, to, item)
}

impl Show {
    /// Applies a transaction: every edit in order, then a full validation.
    /// Either the whole transaction applies or none of it: the show is
    /// unchanged on error. Before the validation, the references to the
    /// position parameters (and the distance) of each channel that no
    /// longer has them go: scene values, MIDI bindings and soft keys. So
    /// no edit fails because a channel's last surround send or its
    /// renderer object went. The result depends only on the show and the
    /// edits, so every copy that applies the same edits stays equal.
    ///
    /// # Errors
    ///
    /// The first error of an edit, or of [`Show::validate`].
    pub fn apply(&mut self, edits: &[Edit]) -> Result<(), ModelError> {
        let mut next = self.clone();
        next.apply_in_place(edits)?;
        *self = next;
        Ok(())
    }

    /// As [`Show::apply`], with no copy of the show: on error the show is
    /// part-way through the edits. Only for a copy that the caller drops
    /// on error, such as a candidate show.
    ///
    /// # Errors
    ///
    /// As [`Show::apply`].
    pub fn apply_in_place(&mut self, edits: &[Edit]) -> Result<(), ModelError> {
        for edit in edits {
            self.apply_edit(edit)?;
        }
        self.drop_lost_positions();
        self.validate()
    }

    /// Applies a committed change. As [`Show::apply`] and
    /// [`Show::apply_sets`]; a new show replaces this one after it
    /// validates. A combined change applies whole or not at all.
    ///
    /// # Errors
    ///
    /// As [`Show::apply`] and [`Show::apply_sets`].
    pub fn apply_change(&mut self, change: &Change) -> Result<(), ModelError> {
        match change {
            Change::Edits(edits) => self.apply(edits),
            Change::Sets(sets) => self.apply_sets(sets),
            Change::Combined { edits, sets } => {
                let mut next = self.clone();
                next.apply_in_place(edits)?;
                next.apply_sets(sets)?;
                *self = next;
                Ok(())
            }
            Change::Show(show) => {
                show.validate()?;
                self.clone_from(show);
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one short arm per edit kind")]
    fn apply_edit(&mut self, edit: &Edit) -> Result<(), ModelError> {
        match edit {
            Edit::AddChannel { channel, at } => {
                insert_at(&mut self.channels, *at, channel.clone())?;
                self.mark_added(StripRef::Channel(channel.id));
                Ok(())
            }
            Edit::RemoveChannel(id) => self.remove_channel(*id),
            Edit::MoveChannel { channel, to } => {
                let from = self.channel_index(*channel)?;
                move_to(&mut self.channels, from, *to)
            }
            Edit::AddBus { bus, at } => {
                insert_at(&mut self.buses, *at, bus.clone())?;
                self.mark_added(StripRef::Bus(bus.id));
                Ok(())
            }
            Edit::RemoveBus(id) => self.remove_bus(*id),
            Edit::MoveBus { bus, to } => {
                let from = self.bus_index(*bus)?;
                move_to(&mut self.buses, from, *to)
            }
            Edit::RenameStrip { strip, name } => {
                name.clone_into(self.existing_strip_mut(*strip)?.name_mut());
                Ok(())
            }
            Edit::SetColour { strip, colour } => {
                *self.existing_strip_mut(*strip)?.colour_mut() = *colour;
                Ok(())
            }
            Edit::RenameShow(name) => {
                name.clone_into(&mut self.name);
                Ok(())
            }
            Edit::CreateFx { fx, slot } => {
                self.fill_slot(*slot, fx.id)?;
                self.fx.push(fx.clone());
                Ok(())
            }
            Edit::RemoveFx(id) => {
                let index = self.fx_index(*id)?;
                self.fx.remove(index);
                self.clear_fx_slot(*id);
                self.purge_all(&[Gone::Fx(*id)]);
                Ok(())
            }
            Edit::MoveFx { fx, slot } => {
                self.fx_index(*fx)?;
                let from = self.fx_owner(*fx).and_then(|strip| {
                    let inserts = self.strip(strip).ok()?.inserts();
                    let index = inserts.iter().position(|held| *held == Some(*fx))?;
                    Some(InsertSlot {
                        strip,
                        index: u8::try_from(index).ok()?,
                    })
                });
                let other = *self
                    .strip(slot.strip)?
                    .inserts()
                    .get(usize::from(slot.index))
                    .ok_or(ModelError::NoSuchSlot(*slot))?;
                self.clear_fx_slot(*fx);
                if let (Some(other), Some(from)) = (other.filter(|other| other != fx), from) {
                    self.clear_fx_slot(other);
                    self.fill_slot(from, other)?;
                }
                self.fill_slot(*slot, *fx)
            }
            Edit::AddSend { from, send } => {
                self.existing_strip_mut(*from)?.sends_mut().push(*send);
                Ok(())
            }
            Edit::RemoveSend { from, to } => self.remove_send(*from, *to),
            Edit::SetBusProfile { bus, profile } => {
                let index = self.bus_index(*bus)?;
                self.buses[index].profile = *profile;
                Ok(())
            }
            Edit::PatchInput(patch) => {
                self.patch
                    .inputs
                    .retain(|input| (input.channel, input.side) != (patch.channel, patch.side));
                self.patch.inputs.push(*patch);
                Ok(())
            }
            Edit::UnpatchInput { channel, side } => {
                self.patch
                    .inputs
                    .retain(|input| (input.channel, input.side) != (*channel, *side));
                Ok(())
            }
            Edit::PatchOutput(patch) => {
                let kept = (self.patch.outputs.iter())
                    .find(|entry| entry.output == patch.output)
                    .and_then(|entry| entry.group);
                let used = self.output_width(patch.source);
                self.unpatch_outputs(patch.output, used);
                self.patch.outputs.push(OutputPatch {
                    group: patch.group.or(kept),
                    ..*patch
                });
                Ok(())
            }
            Edit::UnpatchOutput(channel) => {
                self.unpatch_outputs(*channel, 1);
                Ok(())
            }
            Edit::SetCueSource(source, cue) => {
                self.cue_bus_mut(*cue).idle = *source;
                Ok(())
            }
            Edit::SetRate(rate) => {
                self.rate = *rate;
                Ok(())
            }
            Edit::SetClock(clock) => {
                clock.clone_into(&mut self.clock);
                Ok(())
            }
            Edit::PutTemplate(template) => {
                put(&mut self.templates, template.clone(), |t| {
                    t.id == template.id
                });
                Ok(())
            }
            Edit::RemoveTemplate(id) => {
                let index = self
                    .templates
                    .iter()
                    .position(|t| t.id == *id)
                    .ok_or(ModelError::NotFound(ObjectRef::Template(*id)))?;
                self.templates.remove(index);
                Ok(())
            }
            Edit::PutScene(scene) => {
                self.check_put_scene(scene)?;
                put(&mut self.scenes, scene.clone(), |s| s.id == scene.id);
                Ok(())
            }
            Edit::RemoveScene(id) => {
                let index = self
                    .scenes
                    .iter()
                    .position(|s| s.id == *id)
                    .ok_or(ModelError::NotFound(ObjectRef::Scene(*id)))?;
                if self.scenes[index].locked {
                    return Err(ModelError::SceneLocked(*id));
                }
                self.scenes.remove(index);
                self.purge_all(&[Gone::Scene(*id)]);
                Ok(())
            }
            Edit::SetSafes(safes) => {
                safes.clone_into(&mut self.safes);
                Ok(())
            }
            Edit::SetMidiMap(midi) => {
                midi.clone_into(&mut self.midi);
                Ok(())
            }
            Edit::SetOsc(osc) => {
                self.osc = *osc;
                Ok(())
            }
            Edit::PutReceive(receive) => {
                put(&mut self.aes67.receives, receive.clone(), |r| {
                    r.id == receive.id
                });
                Ok(())
            }
            Edit::PutSend(send) => {
                put(&mut self.aes67.sends, send.clone(), |s| s.id == send.id);
                Ok(())
            }
            Edit::RemoveStream(id) => {
                let aes67 = &mut self.aes67;
                if let Some(index) = aes67.receives.iter().position(|r| r.id == *id) {
                    aes67.receives.remove(index);
                } else if let Some(index) = aes67.sends.iter().position(|s| s.id == *id) {
                    aes67.sends.remove(index);
                } else {
                    return Err(ModelError::NotFound(ObjectRef::Stream(*id)));
                }
                Ok(())
            }
            Edit::SetReceiveDelay(delay) => {
                self.aes67.delay = *delay;
                Ok(())
            }
            Edit::PutLayer(layer) => {
                put(&mut self.layers.layers, layer.clone(), |l| l.id == layer.id);
                Ok(())
            }
            Edit::RemoveLayer(id) => {
                let index = self.layer_index(*id)?;
                self.layers.layers.remove(index);
                Ok(())
            }
            Edit::MoveLayer { layer, to } => {
                let from = self.layer_index(*layer)?;
                move_to(&mut self.layers.layers, from, *to)
            }
            Edit::SetLayerSize(size) => {
                self.layers.size = *size;
                Ok(())
            }
            Edit::SetPluginState { fx, state } => {
                state.clone_into(&mut self.plugin_mut(*fx)?.state);
                Ok(())
            }
            Edit::SetLatencyReserve { fx, frames } => {
                self.plugin_mut(*fx)?.reserve = *frames;
                Ok(())
            }
            Edit::SetWidth { strip, width } => self.set_width(*strip, *width),
            Edit::SetBusFormat { bus, format } => self.set_bus_format(*bus, *format),
            Edit::SetPreFaderPoint { bus, point } => {
                let index = self.bus_index(*bus)?;
                self.buses[index].pre_point = *point;
                Ok(())
            }
            Edit::SetScenePointers(pointers) => {
                self.pointers = *pointers;
                Ok(())
            }
            Edit::AddDca { dca, at } => insert_at(&mut self.dcas, *at, dca.clone()),
            Edit::AddMuteGroup { group, at } => {
                insert_at(&mut self.mute_groups, *at, group.clone())
            }
            Edit::RemoveGroup(group) => {
                match *group {
                    GroupRef::Dca(id) => {
                        let index = self.dca_index(id)?;
                        self.dcas.remove(index);
                    }
                    GroupRef::Mute(id) => {
                        let index = self.mute_group_index(id)?;
                        self.mute_groups.remove(index);
                    }
                }
                self.purge_all(&[Gone::Group(*group)]);
                Ok(())
            }
            Edit::MoveGroup { group, to } => match *group {
                GroupRef::Dca(id) => {
                    let from = self.dca_index(id)?;
                    move_to(&mut self.dcas, from, *to)
                }
                GroupRef::Mute(id) => {
                    let from = self.mute_group_index(id)?;
                    move_to(&mut self.mute_groups, from, *to)
                }
            },
            Edit::SetMember {
                group,
                strip,
                member,
            } => {
                self.strip(*strip)?;
                let members = match *group {
                    GroupRef::Dca(id) => {
                        let index = self.dca_index(id)?;
                        &mut self.dcas[index].members
                    }
                    GroupRef::Mute(id) => {
                        let index = self.mute_group_index(id)?;
                        &mut self.mute_groups[index].members
                    }
                };
                let present = members.contains(strip);
                if *member && !present {
                    members.push(*strip);
                } else if !*member {
                    members.retain(|listed| listed != strip);
                }
                Ok(())
            }
            Edit::RenameGroup { group, name } => {
                let slot = match *group {
                    GroupRef::Dca(id) => {
                        let index = self.dca_index(id)?;
                        &mut self.dcas[index].name
                    }
                    GroupRef::Mute(id) => {
                        let index = self.mute_group_index(id)?;
                        &mut self.mute_groups[index].name
                    }
                };
                name.clone_into(slot);
                Ok(())
            }
            Edit::SetDcaColour { dca, colour } => {
                let index = self.dca_index(*dca)?;
                self.dcas[index].colour = *colour;
                Ok(())
            }
            Edit::SetSoloMode(mode, cue) => {
                self.cue_bus_mut(*cue).solo_mode = *mode;
                Ok(())
            }
            Edit::SetCueExternal { cue, input } => {
                self.cue_bus_mut(*cue).external = *input;
                Ok(())
            }
            Edit::SetSoloSafe { channel, safe } => {
                let index = self.channel_index(*channel)?;
                self.channels[index].solo_safe = *safe;
                Ok(())
            }
            Edit::PutGang(gang) => {
                put(&mut self.gangs, gang.clone(), |g| g.id == gang.id);
                Ok(())
            }
            Edit::SetStaysLive { channel, live } => {
                self.channel(*channel)?;
                let list = &mut self.soundcheck.live;
                list.retain(|id| id != channel);
                if *live {
                    list.push(*channel);
                }
                Ok(())
            }
            Edit::SetSoundcheck(before) => {
                self.soundcheck.before.clone_from(before);
                Ok(())
            }
            Edit::PutCueList(list) => {
                let before = self.active_list().cloned();
                put(&mut self.cue_lists, list.clone(), |l| l.id == list.id);
                self.fix_cue_pointers(before.as_ref());
                Ok(())
            }
            Edit::SetOscTargets(targets) => {
                targets.clone_into(&mut self.osc_targets);
                Ok(())
            }
            Edit::SetMainColumns(columns) => {
                columns.clone_into(&mut self.layers.main);
                Ok(())
            }
            Edit::RemoveCueList(id) => {
                self.cue_list(*id)?;
                self.cue_lists.retain(|list| list.id != *id);
                self.fix_cue_pointers(None);
                Ok(())
            }
            Edit::RemoveGang(id) => {
                self.gang(*id)?;
                self.gangs.retain(|gang| gang.id != *id);
                Ok(())
            }
            Edit::SetKey { fx, key } => {
                let index = self.fx_index(*fx)?;
                self.fx[index].key = *key;
                Ok(())
            }
            Edit::PutSoftKey { key, at } => {
                self.soft_keys.retain(|old| old.id != key.id);
                insert_at(&mut self.soft_keys, *at, key.clone())
            }
            Edit::RemoveSoftKey(id) => {
                let index = self.soft_key_index(*id)?;
                self.soft_keys.remove(index);
                Ok(())
            }
            Edit::MoveSoftKey { key, to } => {
                let from = self.soft_key_index(*key)?;
                move_to(&mut self.soft_keys, from, *to)
            }
            Edit::SetSignalBus { signal, bus, on } => self.set_signal_bus(*signal, *bus, *on),
            Edit::SetTalkbackInput(input) => {
                self.talkback.input = *input;
                Ok(())
            }
            Edit::SetTalkbackDim(on) => {
                self.talkback.dim_cue = *on;
                Ok(())
            }
            Edit::SetFxDisabled { fx, disabled } => {
                let index = self.fx_index(*fx)?;
                self.fx[index].disabled = *disabled;
                Ok(())
            }
            Edit::UpdateFxInScenes { fx, scenes } => {
                // Only a show that holds its scene data has the bodies: the
                // engine commits this edit as the `PutScene` edits of its
                // result.
                let mut data = std::mem::take(&mut self.scene_data);
                let edits = self.update_fx_edits(*fx, scenes, &mut data);
                self.scene_data = data;
                edits?.iter().try_for_each(|edit| self.apply_edit(edit))
            }
            Edit::SetLoudnessTap { tap, on } => {
                let taps = &mut self.loudness.taps;
                match (taps.contains(tap), *on) {
                    (false, true) => taps.push(*tap),
                    (true, false) => taps.retain(|old| old != tap),
                    _ => {}
                }
                Ok(())
            }
            Edit::SetLoudnessMarks(marks) => {
                self.loudness.marks = *marks;
                Ok(())
            }
            Edit::AddPreamp(preamp) => {
                self.preamps.push(preamp.clone());
                Ok(())
            }
            Edit::SetPreamp { preamp, value } => self.set_preamp(*preamp, *value),
            Edit::RemovePreamp(id) => self.remove_preamp(*id),
            Edit::SetPreampLink { preamp, link } => self.set_preamp_link(*preamp, link),
            Edit::MovePreamp { preamp, target } => self.move_preamp(*preamp, target),
            Edit::AddRenderer(renderer) => {
                self.renderers.push(renderer.clone());
                Ok(())
            }
            Edit::SetRenderer(renderer) => self.set_renderer(renderer),
            Edit::RemoveRenderer(id) => self.remove_renderer(*id),
            Edit::SetChannelObject { channel, object } => {
                self.set_channel_object(*channel, *object)
            }
            Edit::AddAutomixGroup(group) => {
                self.automix.push(group.clone());
                Ok(())
            }
            Edit::RemoveAutomixGroup(id) => {
                let group = self.automix_group(*id)?;
                let gone: Vec<Gone> = (group.members.iter())
                    .map(|member| Gone::AutomixMember(member.channel))
                    .chain([Gone::AutomixGroup(*id)])
                    .collect();
                self.automix.retain(|group| group.id != *id);
                self.purge_all(&gone);
                Ok(())
            }
            Edit::RenameAutomixGroup { group, name } => {
                let index = (self.automix.iter())
                    .position(|g| g.id == *group)
                    .ok_or(ModelError::NotFound(ObjectRef::AutomixGroup(*group)))?;
                name.clone_into(&mut self.automix[index].name);
                Ok(())
            }
            Edit::SetAutomixSetup {
                group,
                mode,
                monitors,
            } => {
                let group = (self.automix.iter_mut())
                    .find(|g| g.id == *group)
                    .ok_or(ModelError::NotFound(ObjectRef::AutomixGroup(*group)))?;
                group.mode = *mode;
                group.monitors = *monitors;
                Ok(())
            }
            Edit::SetAutomixMember {
                group,
                channel,
                member,
            } => {
                self.channel(*channel)?;
                self.set_automix_member(*group, *channel, *member)?;
                if !*member && self.automix_of(*channel).is_none() {
                    self.purge_all(&[Gone::AutomixMember(*channel)]);
                }
                Ok(())
            }
            Edit::AddAlignmentGroup(group) => {
                self.patch.groups.push(group.clone());
                Ok(())
            }
            Edit::RenameAlignmentGroup { group, name } => {
                let index = self.alignment_group_index(*group)?;
                name.clone_into(&mut self.patch.groups[index].name);
                Ok(())
            }
            Edit::RemoveAlignmentGroup(id) => {
                let index = self.alignment_group_index(*id)?;
                self.patch.groups.remove(index);
                for output in &mut self.patch.outputs {
                    output.group = output.group.filter(|group| group != id);
                }
                Ok(())
            }
            Edit::SetOutputGroup { output, group } => {
                if let Some(group) = group {
                    self.alignment_group_index(*group)?;
                }
                let entry = (self.patch.outputs.iter_mut())
                    .find(|entry| entry.output == *output)
                    .ok_or(ModelError::NotPatched(*output))?;
                entry.group = *group;
                Ok(())
            }
            Edit::SetGroupLatency { group, fixed_us } => {
                let slot = match group {
                    Some(group) => {
                        let index = self.alignment_group_index(*group)?;
                        &mut self.patch.groups[index].fixed_us
                    }
                    None => &mut self.patch.default_fixed_us,
                };
                *slot = *fixed_us;
                Ok(())
            }
            Edit::SetFxUncompensated { fx, uncompensated } => {
                let index = self.fx_index(*fx)?;
                self.fx[index].uncompensated = *uncompensated;
                Ok(())
            }
        }
    }

    fn alignment_group_index(&self, id: AlignmentGroupId) -> Result<usize, ModelError> {
        self.patch
            .groups
            .iter()
            .position(|group| group.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::AlignmentGroup(id)))
    }

    fn soft_key_index(&self, id: SoftKeyId) -> Result<usize, ModelError> {
        self.soft_keys
            .iter()
            .position(|key| key.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::SoftKey(id)))
    }

    fn dca_index(&self, id: DcaId) -> Result<usize, ModelError> {
        self.dcas
            .iter()
            .position(|dca| dca.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Dca(id)))
    }

    fn mute_group_index(&self, id: MuteGroupId) -> Result<usize, ModelError> {
        self.mute_groups
            .iter()
            .position(|group| group.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::MuteGroup(id)))
    }

    /// Sets the width of a strip and of its FX instances. Validation checks
    /// the patch and the bus inputs at the new width.
    fn set_width(&mut self, strip: StripRef, width: Width) -> Result<(), ModelError> {
        let inserts = match strip {
            StripRef::Channel(id) => {
                let index = self.channel_index(id)?;
                let channel = &mut self.channels[index];
                channel.width = width;
                if width == Width::Mono {
                    channel.clear_stereo_values();
                }
                &channel.inserts
            }
            StripRef::Bus(id) => return self.set_bus_format(id, width.into()),
        };
        for fx in &mut self.fx {
            if inserts.contains(&Some(fx.id)) {
                fx.width = width;
            }
        }
        if width == Width::Mono {
            self.purge_all(&[Gone::StereoParams(strip)]);
        }
        Ok(())
    }

    /// Sets the format of a bus and the width of its FX instances, and
    /// clears the values that the new format does not have. Validation
    /// checks the patch, the sends and the bus inputs in the new format.
    fn set_bus_format(&mut self, id: BusId, format: BusFormat) -> Result<(), ModelError> {
        let index = self.bus_index(id)?;
        let bus = &mut self.buses[index];
        let old = bus.format;
        if old == format {
            return Ok(());
        }
        bus.format = format;
        bus.clear_format_values();
        let inserts = bus.inserts.clone();
        for fx in &mut self.fx {
            if inserts.contains(&Some(fx.id)) {
                fx.width = format.kernel_width();
            }
        }
        let mut gone = Vec::new();
        if format == BusFormat::Mono {
            gone.push(Gone::StereoParams(StripRef::Bus(id)));
        } else if old == BusFormat::Stereo {
            gone.push(Gone::RightPolarity(id));
        }
        if old.is_surround() && !format.is_surround() {
            gone.push(Gone::SurroundSends(id, false));
        } else if old.lfe().is_some() && format.lfe().is_none() {
            gone.push(Gone::SurroundSends(id, true));
        }
        if !format.is_surround() || format.lfe().is_none() {
            for strip in self.channels.iter_mut().map(|ch| &mut ch.sends) {
                reset_surround_sends(strip, id, format);
            }
            for strip in self.buses.iter_mut().map(|bus| &mut bus.sends) {
                reset_surround_sends(strip, id, format);
            }
        }
        self.purge_all(&gone);
        Ok(())
    }

    /// The plug-in data of `fx`.
    fn plugin_mut(&mut self, fx: FxId) -> Result<&mut PluginFx, ModelError> {
        let index = self.fx_index(fx)?;
        self.fx[index]
            .plugin
            .as_deref_mut()
            .ok_or(ModelError::PluginData(fx))
    }

    fn remove_channel(&mut self, id: ChannelId) -> Result<(), ModelError> {
        let index = self.channel_index(id)?;
        let channel = self.channels.remove(index);
        self.patch.inputs.retain(|input| input.channel != id);
        self.patch.outputs.retain(
            |output| !matches!(output.source, OutputSource::Direct { channel, .. } if channel == id),
        );
        self.soundcheck.live.retain(|live| *live != id);
        if let Some(before) = &mut self.soundcheck.before {
            before.retain(|kept| kept.channel != id);
        }
        self.remove_strip_fx(&channel.inserts);
        self.purge(StripRef::Channel(id), &channel.inserts);
        Ok(())
    }

    fn remove_bus(&mut self, id: BusId) -> Result<(), ModelError> {
        let index = self.bus_index(id)?;
        let bus = self.buses.remove(index);
        let channels = self.channels.iter_mut().map(|ch| &mut ch.sends);
        for sends in channels.chain(self.buses.iter_mut().map(|bus| &mut bus.sends)) {
            sends.retain(|send| send.bus != id);
        }
        self.patch
            .outputs
            .retain(|output| output.source != OutputSource::Bus(id));
        for cue in [&mut self.cue, &mut self.cue_b] {
            if cue.idle == CueSource::Bus(id) {
                cue.idle = CueSource::Silent;
            }
        }
        self.remove_signal_bus(id);
        self.remove_strip_fx(&bus.inserts);
        self.purge(StripRef::Bus(id), &bus.inserts);
        Ok(())
    }

    fn remove_send(&mut self, from: StripRef, to: BusId) -> Result<(), ModelError> {
        let sends = self.existing_strip_mut(from)?.sends_mut();
        let index = sends
            .iter()
            .position(|send| send.bus == to)
            .ok_or(ModelError::NoSuchSend { from, to })?;
        sends.remove(index);
        self.purge_all(&[Gone::Send(from, to)]);
        Ok(())
    }

    fn channel_index(&self, id: ChannelId) -> Result<usize, ModelError> {
        self.channels
            .iter()
            .position(|ch| ch.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Channel(id)))
    }

    fn bus_index(&self, id: BusId) -> Result<usize, ModelError> {
        self.buses
            .iter()
            .position(|bus| bus.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Bus(id)))
    }

    fn fx_index(&self, id: FxId) -> Result<usize, ModelError> {
        self.fx
            .iter()
            .position(|fx| fx.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Fx(id)))
    }

    fn existing_strip_mut(&mut self, strip: StripRef) -> Result<&mut dyn Strip, ModelError> {
        self.strip_mut(strip)
            .ok_or(ModelError::NotFound(ObjectRef::from(strip)))
    }

    /// Puts `fx` in the empty position `slot`.
    fn fill_slot(&mut self, slot: InsertSlot, fx: FxId) -> Result<(), ModelError> {
        let position = self
            .existing_strip_mut(slot.strip)?
            .inserts_mut()
            .get_mut(usize::from(slot.index))
            .ok_or(ModelError::NoSuchSlot(slot))?;
        if position.is_some() {
            return Err(ModelError::SlotOccupied(slot));
        }
        *position = Some(fx);
        Ok(())
    }

    /// Empties every insert position that holds `fx`.
    fn clear_fx_slot(&mut self, fx: FxId) {
        let channels = self.channels.iter_mut().map(|ch| &mut ch.inserts);
        for inserts in channels.chain(self.buses.iter_mut().map(|bus| &mut bus.inserts)) {
            for position in inserts.iter_mut().filter(|p| **p == Some(fx)) {
                *position = None;
            }
        }
    }

    /// After `strip` was added: each scene whose body holds groups of
    /// every strip of the show at its capture holds none of them for
    /// `strip` ([`crate::Stored`]).
    fn mark_added(&mut self, strip: StripRef) {
        for scene in &mut self.scenes {
            let mut stored = scene.stored().into_owned();
            let all = (stored.scope.0.iter())
                .any(|rule| rule.strips == StripSet::All && rule.groups != crate::GroupSet::EMPTY);
            if all && !stored.added.contains(&strip) {
                stored.added.push(strip);
                scene.stored = Some(stored);
            }
        }
    }

    /// Removes the FX instances of a removed strip.
    fn remove_strip_fx(&mut self, inserts: &[Option<FxId>]) {
        self.fx.retain(|fx| !inserts.contains(&Some(fx.id)));
    }

    /// Removes the references to a removed strip and its FX instances.
    fn purge(&mut self, strip: StripRef, inserts: &[Option<FxId>]) {
        let gone: Vec<Gone> = std::iter::once(Gone::Strip(strip))
            .chain(inserts.iter().flatten().map(|fx| Gone::Fx(*fx)))
            .collect();
        self.purge_all(&gone);
    }

    /// The position of the layer `id` in the layer order.
    fn layer_index(&self, id: LayerId) -> Result<usize, ModelError> {
        self.layers
            .layers
            .iter()
            .position(|layer| layer.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Layer(id)))
    }

    /// Removes every reference to `gone` from scene scopes and safes (an
    /// FX rule goes with its instance; scene bodies stay as they are), the scene pointers, the MIDI map,
    /// the group members, the side-chain keys, the layers and the soft keys. A layer keeps the column of a removed strip
    /// or group, empty; an instance keyed from a removed strip keys from
    /// itself; a soft key that names a removed object goes. A removed strip
    /// leaves the main section; a main section left empty is automatic.
    fn purge_all(&mut self, gone: &[Gone]) {
        let strip_gone = |strip: &StripRef| {
            gone.iter()
                .any(|g| matches!(g, Gone::Strip(s) if s == strip))
        };
        let fx_gone = |fx: FxId| gone.iter().any(|g| matches!(g, Gone::Fx(id) if *id == fx));
        let prune_scope = |scope: &mut RecallScope| {
            scope
                .0
                .retain(|rule| !matches!(rule.strips, StripSet::Fx(fx) if fx_gone(fx)));
            for rule in &mut scope.0 {
                if let StripSet::Only(strips) = &mut rule.strips {
                    strips.retain(|strip| !strip_gone(strip));
                }
            }
        };
        let group_gone = |group: GroupRef| {
            gone.iter()
                .any(|g| matches!(g, Gone::Group(gone) if *gone == group))
        };
        // Scene bodies keep their values: a recall skips a value whose
        // object went (architecture section 6, "Scenes by reference").
        for scene in &mut self.scenes {
            prune_scope(&mut scene.scope);
            if let Some(stored) = &mut scene.stored {
                prune_scope(&mut stored.scope);
                stored.added.retain(|strip| !strip_gone(strip));
            }
            (scene.actions).retain(|action| match action {
                SoftKeyAction::Control(action) => !gone.iter().any(|g| g.hits_action(action)),
                _ => true,
            });
        }
        prune_scope(&mut self.safes);
        for gone in gone {
            if let Gone::Scene(scene) = *gone {
                let pointers = &mut self.pointers;
                pointers.last = pointers.last.filter(|last| *last != scene);
                pointers.next = pointers.next.filter(|next| *next != scene);
                let before = self.active_list().cloned();
                for list in &mut self.cue_lists {
                    list.cues.retain(|cue| cue.scene != scene);
                }
                self.fix_cue_pointers(before.as_ref());
            }
        }
        self.midi
            .0
            .retain(|binding| !gone.iter().any(|g| g.hits_action(&binding.action)));
        let members = (self.dcas.iter_mut().map(|dca| &mut dca.members))
            .chain(self.mute_groups.iter_mut().map(|group| &mut group.members));
        for members in members {
            members.retain(|strip| !strip_gone(strip));
        }
        for group in &mut self.automix {
            (group.members).retain(|member| !strip_gone(&StripRef::Channel(member.channel)));
        }
        for gang in &mut self.gangs {
            (gang.members).retain(|member| !strip_gone(&StripRef::Channel(*member)));
        }
        for fx in &mut self.fx {
            if fx.key.is_some_and(|key| strip_gone(&key.strip)) {
                fx.key = None;
            }
        }
        self.loudness.taps.retain(|tap| !strip_gone(&tap.strip));
        let item_gone = |item: &LayerItem| {
            item.strip().is_some_and(|strip| strip_gone(&strip))
                || item.group().is_some_and(group_gone)
        };
        for column in self
            .layers
            .layers
            .iter_mut()
            .flat_map(|layer| layer.columns.iter_mut())
        {
            if column.as_ref().is_some_and(item_gone) {
                *column = None;
            }
        }
        if let Some(main) = &mut self.layers.main {
            main.retain(|column| !column.strip().is_some_and(|strip| strip_gone(&strip)));
            if main.is_empty() {
                self.layers.main = None;
            }
        }
        self.soft_keys.retain(|key| match key.action {
            SoftKeyAction::Control(action) => !gone.iter().any(|g| g.hits_action(&action)),
            SoftKeyAction::Mix(item) => !item_gone(&item),
            SoftKeyAction::Spill(dca) => !group_gone(GroupRef::Dca(dca)),
            SoftKeyAction::ClearSolo
            | SoftKeyAction::AllSources(_)
            | SoftKeyAction::Lock
            | SoftKeyAction::Soundcheck
            | SoftKeyAction::TapTempo => true,
        });
    }

    /// Removes every output patch that feeds one of the `len` output
    /// channels from `first`.
    fn unpatch_outputs(&mut self, first: IoChannel, len: u16) {
        let mut outputs = std::mem::take(&mut self.patch.outputs);
        outputs.retain(|output| {
            !overlaps(first, len, output.output, self.output_width(output.source))
        });
        self.patch.outputs = outputs;
    }

    /// The number of output channels that `source` feeds: its width. A
    /// missing bus or channel counts 1; validation rejects its patch.
    pub(crate) fn output_width(&self, source: OutputSource) -> u16 {
        match source {
            OutputSource::Bus(id) => self.bus(id).map_or(1, |bus| format_channels(bus.format)),
            OutputSource::Cue(_) => 2,
            OutputSource::Tie(_) => 1,
            OutputSource::Direct { channel, .. } => self
                .channel(channel)
                .map_or(1, |ch| channel_count(ch.width)),
        }
    }
}

/// Sets the surround values of the sends to `bus` in `sends` that `format`
/// does not have back to their defaults.
fn reset_surround_sends(sends: &mut [BusSend], bus: BusId, format: BusFormat) {
    for send in sends.iter_mut().filter(|send| send.bus == bus) {
        if !format.is_surround() {
            send.position = crate::strip::Position::DEFAULT;
        }
        if format.lfe().is_none() {
            send.lfe_db = f32::NEG_INFINITY;
        }
    }
}

/// True if the I/O ranges `[a, a + a_len)` and `[b, b + b_len)` share a
/// channel.
pub(crate) fn overlaps(a: IoChannel, a_len: u16, b: IoChannel, b_len: u16) -> bool {
    let (a, b) = (u32::from(a.0), u32::from(b.0));
    a < b + u32::from(b_len) && b < a + u32::from(a_len)
}

/// Replaces the item that `same` finds, or appends `item`.
fn put<T>(list: &mut Vec<T>, item: T, same: impl Fn(&T) -> bool) {
    match list.iter_mut().find(|old| same(old)) {
        Some(old) => *old = item,
        None => list.push(item),
    }
}
