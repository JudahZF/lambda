//! Typed model errors. Each names the objects at fault, so a UI can show
//! them. The protocol sends them to clients. CDDL `model-error`.

use minicbor::{Decode, Encode};

use crate::cue::CueId;
use crate::edit::InsertSlot;
use crate::id::{
    AutomixGroupId, BusId, ChannelId, CueListId, FxId, GroupRef, LayerId, ObjectRef, PreampId,
    RendererId, SceneId, SoftKeyId, StreamId, StripRef, TemplateId,
};
use crate::param::ParamRef;
use crate::patch::IoChannel;
use crate::signals::Signal;
use crate::strip::SourceSide;

/// Why the model rejects a show, an edit or a parameter set.
#[derive(Clone, Debug, PartialEq, thiserror::Error, Encode, Decode)]
#[cbor(flat)]
pub enum ModelError {
    /// Two objects have the same ID. Names the second one.
    #[error("duplicate ID {0:?}")]
    #[n(0)]
    DuplicateId(#[n(0)] ObjectRef),
    /// An edit or a reference names an object that does not exist.
    #[error("{0:?} does not exist")]
    #[n(1)]
    NotFound(#[n(0)] ObjectRef),
    /// An object refers to an object that does not exist.
    #[error("{from:?} refers to {to:?}, which does not exist")]
    #[n(2)]
    Dangling {
        /// The object that holds the reference.
        #[n(0)]
        from: ObjectRef,
        /// The missing object.
        #[n(1)]
        to: ObjectRef,
    },
    /// A strip does not have [`crate::STRIP_INSERTS`] insert positions.
    #[error("{strip:?} has {count} insert positions, not {}", crate::STRIP_INSERTS)]
    #[n(3)]
    InsertCount {
        /// The strip.
        #[n(0)]
        strip: StripRef,
        /// Its number of insert positions.
        #[n(1)]
        count: u32,
    },
    /// An insert position does not exist.
    #[error("{0:?} does not exist")]
    #[n(4)]
    NoSuchSlot(#[n(0)] InsertSlot),
    /// An FX instance is put in an insert position that is not empty.
    #[error("{0:?} is not empty")]
    #[n(5)]
    SlotOccupied(#[n(0)] InsertSlot),
    /// An FX instance is in more than one insert position.
    #[error("{0:?} is in more than one insert position")]
    #[n(6)]
    FxPlacedTwice(#[n(0)] FxId),
    /// An FX instance is in no insert position.
    #[error("{0:?} is in no insert position")]
    #[n(7)]
    FxUnplaced(#[n(0)] FxId),
    /// An FX instance's width differs from the width of its strip.
    #[error("{fx:?} does not have the width of {strip:?}")]
    #[n(8)]
    WidthMismatch {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// The strip that holds it.
        #[n(1)]
        strip: StripRef,
    },
    /// The object exists but has no such parameter: an FX parameter ID that
    /// the catalogue does not list, or the right polarity of a mono
    /// channel.
    #[error("{0:?} does not exist")]
    #[n(9)]
    NoSuchParam(#[n(0)] ParamRef),
    /// A value has the wrong kind for its parameter.
    #[error("{0:?} takes another kind of value")]
    #[n(10)]
    WrongValueKind(#[n(0)] ParamRef),
    /// A number is outside its parameter's range, or is not whole where it
    /// must be.
    #[error("{value} is out of range for {target:?}")]
    #[n(11)]
    OutOfRange {
        /// The parameter.
        #[n(0)]
        target: ParamRef,
        /// The value.
        #[cbor(n(1), with = "crate::cbor::float")]
        value: f32,
    },
    /// A parameter set has a ramp, but only a continuous number can ramp.
    #[error("{0:?} cannot ramp")]
    #[n(12)]
    RampNotAllowed(#[n(0)] ParamRef),
    /// A scene stores a value that scenes do not store (solo, cue level).
    #[error("{scene:?} stores {target:?}, which scenes do not store")]
    #[n(13)]
    NotSceneParam {
        /// The scene.
        #[n(0)]
        scene: SceneId,
        /// The parameter.
        #[n(1)]
        target: ParamRef,
    },
    /// A template value has a parameter ID that the catalogue does not
    /// list, or a value out of range.
    #[error("{template:?} position {position}: parameter {param} is unknown or out of range")]
    #[n(14)]
    TemplateParam {
        /// The template.
        #[n(0)]
        template: TemplateId,
        /// The insert position.
        #[n(1)]
        position: u8,
        /// The parameter ID.
        #[n(2)]
        param: u16,
    },
    /// A template fills more insert positions than allowed.
    #[error("{template:?} has {positions} insert positions, too many")]
    #[n(15)]
    TemplateTooLong {
        /// The template.
        #[n(0)]
        template: TemplateId,
        /// Its insert positions.
        #[n(1)]
        positions: u32,
    },
    /// Bus sends make a cycle. Lists the buses on the cycle, in send order.
    #[error("bus sends make a cycle: {0:?}")]
    #[n(16)]
    BusCycle(#[n(0)] Vec<BusId>),
    /// The sends into a bus need more connections than its profile has.
    #[error("{bus:?} needs {needed} input connections, its profile has {available}")]
    #[n(17)]
    BusFanIn {
        /// The bus.
        #[n(0)]
        bus: BusId,
        /// The mono connections that its sends need.
        #[n(1)]
        needed: u32,
        /// The connections of its profile.
        #[n(2)]
        available: u32,
    },
    /// A strip has two sends to one bus.
    #[error("{from:?} has two sends to {to:?}")]
    #[n(18)]
    DuplicateSend {
        /// The sending strip.
        #[n(0)]
        from: StripRef,
        /// The bus.
        #[n(1)]
        to: BusId,
    },
    /// A channel side is patched twice.
    #[error("{channel:?} source {side:?} is patched twice")]
    #[n(19)]
    DuplicateInputPatch {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// The side.
        #[n(1)]
        side: SourceSide,
    },
    /// Two sources feed one output channel.
    #[error("output {0:?} has two sources")]
    #[n(20)]
    OutputConflict(#[n(0)] IoChannel),
    /// A stereo patch starts at the last I/O channel, so its pair does not
    /// exist.
    #[error("the stereo pair at {0:?} passes the last I/O channel")]
    #[n(21)]
    IoChannelRange(#[n(0)] IoChannel),
    /// Two scenes have the same number. Names the second one.
    #[error("{scene:?} has number {number}, which another scene has")]
    #[n(22)]
    DuplicateSceneNumber {
        /// The scene.
        #[n(0)]
        scene: SceneId,
        /// The number.
        #[n(1)]
        number: u16,
    },
    /// A MIDI binding sets a parameter that is not a continuous number.
    #[error("MIDI cannot set {0:?}")]
    #[n(23)]
    MidiTarget(#[n(0)] ParamRef),
    /// A position in an ordered list is past its end.
    #[error("position {index} is past the end ({len})")]
    #[n(24)]
    Position {
        /// The position.
        #[n(0)]
        index: u32,
        /// The list length.
        #[n(1)]
        len: u32,
    },
    /// A strip has no send to a bus.
    #[error("{from:?} has no send to {to:?}")]
    #[n(25)]
    NoSuchSend {
        /// The strip.
        #[n(0)]
        from: StripRef,
        /// The bus.
        #[n(1)]
        to: BusId,
    },
    /// A scene stores the same parameter more than once.
    #[error("{scene:?} stores {target:?} more than once")]
    #[n(26)]
    DuplicateSetting {
        /// The scene.
        #[n(0)]
        scene: SceneId,
        /// The repeated parameter.
        #[n(1)]
        target: ParamRef,
    },
    /// An AES67 stream passes the last AES67 channel. For a receive, the
    /// first input is past the last one.
    #[error("{0:?} passes the last AES67 channel")]
    #[n(27)]
    StreamRange(#[n(0)] StreamId),
    /// Two receives start at the same AES67 input, or two sends share an
    /// AES67 output. Names the second stream.
    #[error("{stream:?} overlaps {other:?}")]
    #[n(28)]
    StreamOverlap {
        /// The second stream.
        #[n(0)]
        stream: StreamId,
        /// The first stream.
        #[n(1)]
        other: StreamId,
    },
    /// A send has more channels than one packet holds at the show rate and
    /// its packet time.
    #[error("{stream:?} has {channels} channels, at most {max} fit in a packet")]
    #[n(29)]
    StreamChannels {
        /// The send.
        #[n(0)]
        stream: StreamId,
        /// Its channel count.
        #[n(1)]
        channels: u8,
        /// The most channels.
        #[n(2)]
        max: u8,
    },
    /// An AES67 stream has an empty session name, or a send has the
    /// session name of an earlier send.
    #[error("{0:?} has an empty or repeated session name")]
    #[n(30)]
    SessionName(#[n(0)] StreamId),
    /// A send has the multicast group of an earlier send.
    #[error("{0:?} has the multicast group of another send")]
    #[n(31)]
    DuplicateGroup(#[n(0)] StreamId),
    /// An FX instance has plug-in data but is not a plug-in, or is a
    /// plug-in without plug-in data. Also for a plug-in edit on another
    /// kind.
    #[error("{0:?} has plug-in data that does not match its kind")]
    #[n(32)]
    PluginData(#[n(0)] FxId),
    /// A plug-in reference has an empty or too long class ID, or an empty
    /// name.
    #[error("{0:?} has an invalid plug-in reference")]
    #[n(33)]
    PluginReference(#[n(0)] FxId),
    /// A plug-in state blob is larger than `MAX_PLUGIN_STATE_BYTES`.
    #[error("{fx:?} has a plug-in state of {bytes} bytes, too large")]
    #[n(34)]
    PluginStateSize {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// The size of its state.
        #[n(1)]
        bytes: u32,
    },
    /// A latency reserve is larger than `MAX_LATENCY_RESERVE`.
    #[error("{fx:?} has a latency reserve of {frames} frames, too large")]
    #[n(35)]
    LatencyReserve {
        /// The FX instance.
        #[n(0)]
        fx: FxId,
        /// Its reserve.
        #[n(1)]
        frames: u32,
    },
    /// A template holds a plug-in. Templates hold catalogue kinds only.
    #[error("{template:?} position {position} holds a plug-in")]
    #[n(36)]
    TemplatePlugin {
        /// The template.
        #[n(0)]
        template: TemplateId,
        /// The insert position.
        #[n(1)]
        position: u8,
    },
    /// A layer has more columns than the largest layer size.
    #[error("{layer:?} has {columns} columns")]
    #[n(37)]
    LayerColumns {
        /// The layer.
        #[n(0)]
        layer: LayerId,
        /// Its column count.
        #[n(1)]
        columns: u32,
    },
    /// The show has more layers than a show may hold.
    #[error("the show has {0} layers")]
    #[n(38)]
    TooManyLayers(#[n(0)] u32),
    /// An edit removes a locked scene, or changes its scope or its stored
    /// values.
    #[error("{0:?} is locked")]
    #[n(45)]
    SceneLocked(#[n(0)] SceneId),
    /// The show has more DCA groups than a show may hold.
    #[error("the show has {0} DCA groups")]
    #[n(46)]
    TooManyDcas(#[n(0)] u32),
    /// The show has more mute groups than a show may hold.
    #[error("the show has {0} mute groups")]
    #[n(47)]
    TooManyMuteGroups(#[n(0)] u32),
    /// A group lists a strip more than once.
    #[error("{group:?} lists {strip:?} more than once")]
    #[n(48)]
    DuplicateMember {
        /// The group.
        #[n(0)]
        group: GroupRef,
        /// The strip.
        #[n(1)]
        strip: StripRef,
    },
    /// An FX instance has a side-chain key, but its kind takes none.
    #[error("{0:?} cannot take a side-chain key")]
    #[n(49)]
    KeyKind(#[n(0)] FxId),
    /// A side-chain key makes a cycle through sends and keys, or comes
    /// from the instance's own strip after its inserts.
    #[error("the side-chain key of {0:?} makes a cycle")]
    #[n(50)]
    KeyCycle(#[n(0)] FxId),
    /// The show has more soft keys than a show may hold.
    #[error("the show has {0} soft keys")]
    #[n(51)]
    TooManySoftKeys(#[n(0)] u32),
    /// A soft key's action does not fit its target: a toggle of a value
    /// that is not a switch, a value that the target does not take, a
    /// parameter that the target does not have, or a MIDI action that a
    /// press cannot trigger.
    #[error("{0:?} has an action that does not fit its target")]
    #[n(52)]
    SoftKeyAction(#[n(0)] SoftKeyId),
    /// A destination of the generator or talkback is not a bus of the show.
    #[error("the {signal:?} destination {bus:?} does not exist")]
    #[n(53)]
    SignalBus {
        /// The generator or talkback.
        #[n(0)]
        signal: Signal,
        /// The missing bus.
        #[n(1)]
        bus: BusId,
    },
    /// The generator or talkback lists a destination bus more than once.
    #[error("the {signal:?} lists {bus:?} more than once")]
    #[n(54)]
    DuplicateSignalBus {
        /// The generator or talkback.
        #[n(0)]
        signal: Signal,
        /// The repeated bus.
        #[n(1)]
        bus: BusId,
    },
    /// A scope names an FX instance in more than one rule, or an FX rule
    /// holds a group other than [`crate::ParamGroup::Inserts`].
    #[error("a scope rule for {0:?} is not valid")]
    #[n(58)]
    FxRule(#[n(0)] FxId),
    /// The plug-in states of the show, each counted once for each instance
    /// that holds it, have more bytes together than `MAX_SHOW_STATE_BYTES`.
    #[error("the plug-in states of the show have {0} bytes together, too many")]
    #[n(59)]
    ShowStateSize(#[n(0)] u64),
    /// The show has more metered taps than a show may hold, or names a tap
    /// twice.
    #[error("the show has {0} metered taps, or one twice")]
    #[n(62)]
    LoudnessTaps(#[n(0)] u32),
    /// A loudness target or a true-peak limit is not finite or is out of
    /// its range.
    #[error("a loudness mark is out of range")]
    #[n(63)]
    LoudnessMark,
    /// A preamp names a target that an earlier preamp names.
    #[error("{0:?} names a target that another preamp names")]
    #[n(79)]
    PreampTarget(#[n(0)] PreampId),
    /// A preamp value, or its value in a scene, is outside the model's
    /// range (`lambda_model::preamp_range`).
    #[error("a value of {0:?} is out of range")]
    #[n(80)]
    PreampRange(#[n(0)] PreampId),
    /// The show has more alignment groups than a show may hold
    /// ([`crate::MAX_ALIGNMENT_GROUPS`]).
    #[error("the show has {0} alignment groups")]
    #[n(69)]
    TooManyAlignmentGroups(#[n(0)] u32),
    /// A fixed group latency, in µs, is above
    /// [`crate::MAX_FIXED_LATENCY_US`].
    #[error("a fixed latency of {0} µs is out of range")]
    #[n(70)]
    FixedLatency(#[n(0)] u32),
    /// No output patch entry starts at this output channel.
    #[error("no output is patched at {0:?}")]
    #[n(71)]
    NotPatched(#[n(0)] IoChannel),
    /// A name, label or note has more bytes than `MAX_TEXT_BYTES`: the
    /// bytes of the longest one.
    #[error("a text of the show has {0} bytes, too many")]
    #[n(90)]
    TextSize(#[n(0)] u32),
    /// A client transaction holds a phantom power edit of this preamp and
    /// another edit. Phantom power is a transaction of its own
    /// ([`crate::check_phantom_alone`]).
    #[error("phantom power of preamp {0:?} must be a transaction of its own")]
    #[n(111)]
    PhantomNotAlone(#[n(0)] PreampId),
    /// A send from a surround bus to a bus whose format it cannot feed:
    /// a surround bus sends only to a bus of its own format (channel for
    /// channel) or to a mono or stereo bus (its fold to stereo).
    #[error(
        "a send from {from:?} cannot feed {to:?}: a surround bus sends only to its own format, a stereo bus or a mono bus"
    )]
    #[n(112)]
    SendFormat {
        /// The sending bus.
        #[n(0)]
        from: BusId,
        /// The receiving bus.
        #[n(1)]
        to: BusId,
    },
    /// Two channels name the same object of a renderer.
    #[error("two channels name object {number} of renderer {renderer:?}")]
    #[n(133)]
    ObjectTaken {
        /// The renderer.
        #[n(0)]
        renderer: RendererId,
        /// The object number.
        #[n(1)]
        number: u16,
    },
    /// The show has more than [`crate::MAX_RENDERERS`] renderers: the
    /// count.
    #[error("the show has {0} object renderers, too many")]
    #[n(134)]
    Renderers(#[n(0)] u32),
    /// A preamp that is not a driver preamp has a link, a link names an
    /// engine input twice, or it names more than
    /// [`crate::MAX_PREAMP_LINK`].
    #[error("the link of {0:?} is not valid")]
    #[n(144)]
    PreampLink(#[n(0)] PreampId),
    /// Two preamps link to this engine input.
    #[error("two preamps link to {0:?}")]
    #[n(145)]
    LinkTaken(#[n(0)] IoChannel),
    /// A driver target names a driver that is not a package name, or a
    /// device ID that is empty or longer than
    /// [`crate::MAX_DRIVER_DEVICE_BYTES`].
    #[error("the driver target of {0:?} is not valid")]
    #[n(146)]
    PreampDriver(#[n(0)] PreampId),
    /// More than [`crate::MAX_AUTOMIX_GROUPS`] automix groups.
    #[error("the show has {0} automix groups, too many")]
    #[n(147)]
    TooManyAutomixGroups(#[n(0)] u32),
    /// An automix group has more than [`crate::MAX_AUTOMIX_MEMBERS`]
    /// members.
    #[error("{0:?} has too many members")]
    #[n(148)]
    AutomixMembers(#[n(0)] AutomixGroupId),
    /// A channel is a member of two automix groups, or twice of one.
    #[error("{0:?} is in more than one automix group")]
    #[n(149)]
    AutomixChannel(#[n(0)] ChannelId),
    /// A scene stores the name, or the groups, of one strip more than once.
    #[error("{scene:?} stores the name or the groups of {strip:?} more than once")]
    #[n(150)]
    DuplicateStripSetting {
        /// The scene.
        #[n(0)]
        scene: SceneId,
        /// The repeated strip.
        #[n(1)]
        strip: StripRef,
    },
    /// More than [`crate::MAX_GANGS`] gangs: the count.
    #[error("the show has {0} gangs, too many")]
    #[n(151)]
    TooManyGangs(#[n(0)] u32),
    /// A channel is a member of two gangs, or twice of one.
    #[error("{0:?} is in more than one gang")]
    #[n(152)]
    GangMember(#[n(0)] ChannelId),
    /// More than [`crate::MAX_SCENES`] scenes: the count.
    #[error("the show has {0} scenes, too many")]
    #[n(153)]
    TooManyScenes(#[n(0)] u32),
    /// The scene data of the show (every body and target table, each
    /// once) passes [`crate::MAX_SHOW_SCENE_BYTES`], or one body or table
    /// passes [`crate::MAX_SCENE_DATA_BYTES`]: the bytes.
    #[error("the scene data has {0} bytes, too many")]
    #[n(154)]
    SceneDataSize(#[n(0)] u64),
    /// The body of a scene, or its target table, is missing, does not
    /// decode, or does not match the counts of the scene.
    #[error("the stored values of {0:?} are missing or not valid")]
    #[n(155)]
    SceneData(#[n(0)] SceneId),
    /// Solo in place is armed on this cue bus: one cue bus at a time holds
    /// it, so the other cannot arm it.
    #[error("solo in place is armed on {0:?}")]
    #[n(156)]
    SoloInPlaceHeld(#[n(0)] CueId),
    /// More than [`crate::MAX_CUE_LISTS`] cue lists: the count.
    #[error("the show has {0} cue lists, too many")]
    #[n(157)]
    TooManyCueLists(#[n(0)] u32),
    /// A cue list has more than [`crate::MAX_CUES`] cues, or a cue ID that
    /// another cue of the show has.
    #[error("{0:?} has too many cues or a cue ID twice")]
    #[n(158)]
    CueList(#[n(0)] CueListId),
    /// The scene pointers name a cue that the active cue list does not
    /// hold, or a cue with no active list.
    #[error("the scene pointers name a cue of no active list")]
    #[n(159)]
    CuePointers,
    /// A scene has more than [`crate::MAX_SCENE_ACTIONS`] actions, or one
    /// that a scene cannot run (a scene recall or step, a surface key,
    /// soundcheck) or whose target does not fit.
    #[error("{0:?} has an action that a scene cannot run")]
    #[n(160)]
    SceneAction(#[n(0)] SceneId),
    /// The OSC targets: more than [`crate::MAX_OSC_TARGETS`], or a name
    /// that is empty, too long, or that another target has.
    #[error("the OSC targets are too many or their names repeat")]
    #[n(161)]
    OscTargets,
    /// The main section has no column, more than
    /// [`crate::MAX_MAIN_COLUMNS`], or one column twice.
    #[error("the main section has no column, too many, or one twice")]
    #[n(162)]
    MainColumns,
}
