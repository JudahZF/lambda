//! Versioned Lambda show model: channels, buses, inserts, FX instances,
//! patch, the two cue buses, DCA and mute groups, scenes, AES67 streams, layers,
//! soft keys, the signal generator, talkback, remote preamps, object
//! renderers and automix groups.
//!
//! - [`Show`] is the show document. [`load_show`] reads one of any
//!   supported format version; [`cbor::encode`] writes one.
//! - [`Show::apply`] applies a transaction of structural [`Edit`]s.
//!   [`Show::apply_sets`] applies [`ParamSet`]s. Both validate first and
//!   leave the show unchanged on error, and both are deterministic, so
//!   every client that replays a committed [`Change`] keeps an equal copy.
//! - [`Show::validate`] checks every model rule and returns a typed
//!   [`ModelError`] that names the objects at fault.
//! - [`Show::capture`] and [`Show::plan_recall`] store and recall scenes.
//! - [`Preset`] holds the settings of one FX or of a strip's processing,
//!   outside any show; [`factory_presets`] are the read-only ones.
//! - [`Starter::edits`] fills a new show: the Standard channel template,
//!   and for most starters a main bus, channels and monitor buses.
//!
//! FX kinds and their parameter descriptors come from `lambda-catalogue`;
//! the model does not depend on `lambda-dsp`. A [`FxKind::Plugin`] instance
//! carries its own plug-in data ([`PluginFx`]) and parameter values by VST3
//! parameter ID. All encoding is deterministic CBOR; `spec/protocol.cddl` is
//! the schema. No I/O.

mod aes67;
mod automix;
mod capture;
pub mod cbor;
mod control;
mod cue;
mod cues;
mod edit;
mod error;
mod fx;
mod gang;
mod groups;
#[macro_use]
mod id;
mod layer;
mod loudness;
mod migrate;
mod param;
mod patch;
mod preamp;
mod preset;
mod renderer;
mod scene;
mod scene_actions;
mod show;
mod signals;
mod softkey;
mod soundcheck;
mod starter;
mod strip;
mod template;
mod tempo;
mod validate;

pub use aes67::{
    AES67_CHANNELS, Aes67, Aes67Receive, Aes67Send, MAX_PAYLOAD_BYTES, MAX_STREAM_CHANNELS,
    MulticastGroup, PacketTime, PtpDomain, ReceiveDelay,
};
pub use automix::{
    AutomixGroup, AutomixGroupParam, AutomixMember, AutomixMemberParam, AutomixMode,
    MAX_AUTOMIX_GROUPS, MAX_AUTOMIX_MEMBERS,
};
pub use capture::{Capture, SceneSet};
pub use control::{
    DEFAULT_OSC_PORT, MidiAction, MidiBinding, MidiChannel, MidiMap, MidiMessage, MidiPattern,
    OscSettings, PITCH_BEND_MAX, SceneStep, U7, fader_db, fader_position,
};
pub use cue::{CueBus, CueId, CueSource};
pub use cues::{CueList, ListCue, MAX_CUE_LISTS, MAX_CUES};
pub use edit::{Change, Edit, InsertSlot};
pub use error::ModelError;
pub use fx::{
    FxInstance, KeySource, MAX_CLASS_ID_BYTES, MAX_LATENCY_RESERVE, MAX_PLUGIN_STATE_BYTES,
    MAX_SHOW_STATE_BYTES, ParamValues, PluginFx, PluginParamId, PluginPlatform, PluginRef,
    PluginState, PluginValues, StateHash, StateRef,
};
pub use gang::{Gang, LINK_FLOOR_DB, Link, LinkSet, MAX_GANGS, linked_level};
pub use groups::{Dca, MAX_DCAS, MAX_MUTE_GROUPS, MuteGroup, Mutes, SoloMode, combined_fader_db};
pub use id::{
    AlignmentGroupId, AutomixGroupId, BusId, ChannelId, CueListId, DcaId, FxId, GangId, GroupRef,
    LayerId, ListCueId, MuteGroupId, ObjectRef, PreampId, RendererId, SceneId, ShowId, SoftKeyId,
    StreamId, StripRef, TemplateId,
};
pub use layer::{
    Layer, LayerItem, LayerSize, Layers, MAX_LAYER_COLUMNS, MAX_LAYERS, MAX_MAIN_COLUMNS,
    MainColumn,
};
pub use loudness::{
    LOUDNESS_TARGET_LUFS, Loudness, LoudnessMarks, LoudnessTap, MAX_LOUDNESS_TAPS, MeterTap,
    TRUE_PEAK_LIMIT_DB,
};
pub use migrate::{LoadError, decode_show, load_show};
pub use param::{
    BusParam, ChannelParam, CueParam, MAX_RAMP_MS, POSITION_PARAMS, ParamGroup, ParamRef, ParamSet,
    ParamValue, Ramp, SendParam, ValueSpec, range, send_param, send_params, send_position,
};
pub use patch::{
    AlignmentGroup, DirectTap, InputPatch, IoChannel, MAX_ALIGNMENT_GROUPS, MAX_FIXED_LATENCY_US,
    OutputPatch, OutputSource, Patch, VIRTUAL_BASE,
};
pub use preamp::{
    LevelChange, MAX_DRIVER_DEVICE_BYTES, MAX_DRIVER_NAME_BYTES, MAX_PREAMP_LINK, Preamp,
    PreampSetting, PreampTarget, PreampValue, PreampValues, check_phantom_alone,
    range as preamp_range,
};
pub use preset::{
    MAX_PRESET_BYTES, MAX_PRESET_NAME_BYTES, PRESET_FILE_FORMAT, Preset, PresetBody, PresetError,
    PresetFile, PresetFileError, PresetFx, PresetId, PresetInput, PresetKind, PresetLabel,
    StripPreset, factory_preset, factory_presets,
};
pub use renderer::{ADM_OSC_PORT, ChannelObject, MAX_RENDERERS, Renderer, RendererProtocol};
pub use scene::{
    GroupSet, MAX_SCENE_ACTIONS, MAX_SCENE_DATA_BYTES, MAX_SCENES, MAX_SHOW_SCENE_BYTES,
    MemberSetting, NameSetting, RecallPlan, RecallScope, Scene, SceneContent, SceneCounts,
    SceneData, ScenePointers, SceneReader, SceneStore, ScopeRule, Setting, Stored, StripSet,
    body_targets, scene_data_names,
};
pub use scene_actions::{
    ActionTarget, MAX_OSC_ARGS, MAX_OSC_TARGETS, MidiSend, OscArg, OscTarget, SceneSend,
    action_target, needs_holder, scene_can_run,
};
pub use show::{ClockSource, FORMAT_VERSION, Format, Lookup, Show};
pub use signals::{Generator, GeneratorParam, Signal, Talkback, TalkbackParam};
pub use softkey::{MAX_SOFT_KEYS, SoftKey, SoftKeyAction};
pub use soundcheck::{KeptSource, Soundcheck, StartSource};
pub use starter::{STANDARD_TEMPLATE, Starter, standard_template};
pub use strip::{
    Bus, BusPreset, BusProfile, BusSend, Channel, Colour, Position, PreFaderPoint, STRIP_INSERTS,
    Solo, SourceSide, Strip, Tap, channel_count, format_channels,
};
pub use template::{ChannelTemplate, MAX_TEMPLATE_INSERTS, TemplateFx};
pub use tempo::{DELAY_TEMPO, TAP_DEBOUNCE, TAP_TIMEOUT, TEMPO_BPM, TapEstimator, tempo_set};
pub use validate::MAX_TEXT_BYTES;

/// The `lambda-catalogue` types that the model uses in its public API.
pub use lambda_catalogue::base::StereoMode;
pub use lambda_catalogue::generator::GeneratorKind;
pub use lambda_catalogue::preamp_model::{PARAMS as PREAMP_PARAMS, PreampModelKind};
pub use lambda_catalogue::{
    BusFormat, FxKind, ParamDesc, ParamId, ParamKind, SampleRate, Taper, Unit, Width,
};
