//! The banners and the words for notices, reasons and objects.

use std::fmt::Write as _;

use egui::{Align2, Pos2, Sense, Ui};
use lambda_model::{
    BusId, BusParam, ChannelParam, Edit, FxId, GeneratorParam, InsertSlot, IoChannel, MAX_DCAS,
    MAX_LAYER_COLUMNS, MAX_LAYERS, MAX_LOUDNESS_TAPS, MAX_MUTE_GROUPS, MAX_SOFT_KEYS, ModelError,
    ObjectRef, ParamRef, STRIP_INSERTS, SceneId, SendParam, Show, Signal, SourceSide, StreamId,
    StripRef, TalkbackParam, TemplateId,
};
use lambda_protocol::{
    ClockReport, Failure, HostFault, HostReport, InputReport, Limit, NotReady, ProtectSide,
    PtpState, Reason, RecallFault, RedundancyReport, RedundancyState, RefusalReason, ShowRecovery,
};
use uuid::Uuid;

use crate::app::{Cx, HostNotice, NoticeAction, NoticeLevel, Overlay};
use crate::connect::ConnectError;
use crate::mirror::{Notice, Rejection};
use crate::screens::mixer;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{action, dim_action, paint_text};
use crate::theme::{HAIRLINE, LINE, Role, Token, radius, space};

/// A short form of an object ID, for an object with no name here: its
/// last eight hex digits.
fn short_id(id: Uuid) -> String {
    format!("{:08x}", id.as_u128() & 0xffff_ffff)
}

/// The operator name of an object: from the show, or from the edits that
/// were to create it. An FX instance is named by its kind and insert
/// position. An object that neither knows shows as its kind and a short
/// ID.
pub fn object_name(show: Option<&Show>, edits: &[Edit], object: ObjectRef) -> String {
    let strip_name = |strip: StripRef| {
        show.and_then(|show| show.strip(strip).ok())
            .map(|strip| strip.name().to_owned())
            .or_else(|| {
                edits.iter().find_map(|edit| match edit {
                    Edit::AddChannel { channel, .. } if StripRef::Channel(channel.id) == strip => {
                        Some(channel.name.clone())
                    }
                    Edit::AddBus { bus, .. } if StripRef::Bus(bus.id) == strip => {
                        Some(bus.name.clone())
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| match strip {
                StripRef::Channel(id) => format!("channel {}", short_id(id.0)),
                StripRef::Bus(id) => format!("bus {}", short_id(id.0)),
            })
    };
    match object {
        ObjectRef::Channel(id) => strip_name(StripRef::Channel(id)),
        ObjectRef::Bus(id) => strip_name(StripRef::Bus(id)),
        ObjectRef::Fx(id) => match fx_place(show, edits, id) {
            Some((name, slot)) => format!(
                "{name} on {} insert {}",
                strip_name(slot.strip),
                u16::from(slot.index) + 1
            ),
            None => format!("FX {}", short_id(id.0)),
        },
        ObjectRef::Scene(id) => show.and_then(|show| show.scene(id).ok()).map_or_else(
            || format!("scene {}", short_id(id.0)),
            |scene| scene.name.clone(),
        ),
        ObjectRef::Template(id) => show
            .and_then(|show| show.templates.iter().find(|t| t.id == id))
            .map_or_else(
                || format!("template {}", short_id(id.0)),
                |t| t.name.clone(),
            ),
        ObjectRef::Stream(id) => show
            .and_then(|show| {
                let receives = show.aes67.receives.iter().map(|r| (r.id, &r.session));
                let sends = show.aes67.sends.iter().map(|s| (s.id, &s.session));
                receives.chain(sends).find(|(stream, _)| *stream == id)
            })
            .map_or_else(
                || format!("AES67 stream {}", short_id(id.0)),
                |(_, session)| format!("AES67 stream {session}"),
            ),
        ObjectRef::Layer(id) => show
            .and_then(|show| show.layers.layers.iter().position(|l| l.id == id))
            .map_or_else(
                || format!("layer {}", short_id(id.0)),
                |index| format!("layer {}", mixer::letter(index)),
            ),
        ObjectRef::Dca(id) => show
            .and_then(|show| show.dca(id).ok())
            .map_or_else(|| format!("DCA {}", short_id(id.0)), |dca| dca.name.clone()),
        ObjectRef::MuteGroup(id) => show.and_then(|show| show.mute_group(id).ok()).map_or_else(
            || format!("mute group {}", short_id(id.0)),
            |group| group.name.clone(),
        ),
        ObjectRef::SoftKey(id) => show
            .and_then(|show| show.soft_keys.iter().position(|key| key.id == id))
            .map_or_else(
                || format!("soft key {}", short_id(id.0)),
                |index| format!("soft key {}", index + 1),
            ),
        ObjectRef::Preamp(id) => show.and_then(|show| show.preamp(id).ok()).map_or_else(
            || format!("preamp {}", short_id(id.0)),
            |preamp| super::preamp::target_name(None, &preamp.target),
        ),
        ObjectRef::AlignmentGroup(id) => {
            show.and_then(|show| show.patch.group(id).ok()).map_or_else(
                || format!("alignment group {}", short_id(id.0)),
                |group| group.name.clone(),
            )
        }
        ObjectRef::Renderer(id) => show.and_then(|show| show.renderer(id).ok()).map_or_else(
            || format!("renderer {}", short_id(id.0)),
            |renderer| renderer.name.clone(),
        ),
        ObjectRef::AutomixGroup(id) => show
            .and_then(|show| show.automix_group(id).ok())
            .map_or_else(
                || format!("automix group {}", short_id(id.0)),
                |group| group.name.clone(),
            ),
        ObjectRef::Gang(id) => show.and_then(|show| show.gang(id).ok()).map_or_else(
            || format!("gang {}", short_id(id.0)),
            |gang| format!("gang {}", gang.name),
        ),
        ObjectRef::CueList(id) => show.and_then(|show| show.cue_list(id).ok()).map_or_else(
            || format!("cue list {}", short_id(id.0)),
            |list| format!("cue list {}", list.name),
        ),
    }
}

/// The name and insert position of an FX instance: from the show, or from
/// the edits that were to create it.
fn fx_place(show: Option<&Show>, edits: &[Edit], id: FxId) -> Option<(String, InsertSlot)> {
    let existing = show.and_then(|show| {
        let name = show.fx(id).ok()?.name().to_owned();
        let strip = show.fx_owner(id)?;
        let inserts = show.strip(strip).ok()?.inserts();
        let index = inserts.iter().position(|fx| *fx == Some(id))?;
        let index = u8::try_from(index).ok()?;
        Some((name, InsertSlot { strip, index }))
    });
    existing.or_else(|| {
        edits.iter().find_map(|edit| match edit {
            Edit::CreateFx { fx, slot } if fx.id == id => Some((fx.name().to_owned(), *slot)),
            _ => None,
        })
    })
}

/// The operator name of a parameter: `Vox fader`, `Threshold of
/// Compressor on Vox insert 1`.
#[allow(clippy::too_many_lines, reason = "one short arm per parameter kind")]
pub fn param_name(show: Option<&Show>, target: ParamRef) -> String {
    let name = |object: ObjectRef| object_name(show, &[], object);
    match target {
        ParamRef::Channel(id, param) => {
            let what = match param {
                ChannelParam::Source => "source",
                ChannelParam::Trim => "trim",
                ChannelParam::InvertLeft => "left polarity",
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
            };
            format!("{} {what}", name(ObjectRef::Channel(id)))
        }
        ParamRef::Bus(id, param) => {
            let what = match param {
                BusParam::Mute => "mute",
                BusParam::Fader => "fader",
                BusParam::Pan => "pan",
                BusParam::FollowPan => "follow pan",
                BusParam::Trim => "trim",
                BusParam::InvertLeft => "left polarity",
                BusParam::InvertRight => "right polarity",
                BusParam::Delay => "delay",
            };
            format!("{} {what}", name(ObjectRef::Bus(id)))
        }
        ParamRef::Send { from, to, param } => {
            let what = match param {
                SendParam::Level => "level",
                SendParam::Pan => "pan",
                SendParam::Tap => "tap point",
                SendParam::On => "switch",
                SendParam::Azimuth => "azimuth",
                SendParam::Elevation => "elevation",
                SendParam::Divergence => "divergence",
                SendParam::CentreShare => "centre share",
                SendParam::Spread => "spread",
                SendParam::Lfe => "LFE level",
            };
            format!(
                "{} send to {} {what}",
                name(from.into()),
                name(ObjectRef::Bus(to))
            )
        }
        ParamRef::Fx(id, param) => {
            let what = show
                .and_then(|show| show.fx(id).ok())
                .and_then(|fx| fx.kind.params().iter().find(|desc| desc.id == param))
                .map_or_else(
                    || format!("parameter {}", param.0),
                    |desc| desc.name.to_owned(),
                );
            format!("{what} of {}", name(ObjectRef::Fx(id)))
        }
        ParamRef::FxBypass(id) => format!("bypass of {}", name(ObjectRef::Fx(id))),
        ParamRef::Solo(strip) => format!("{} solo", name(strip.into())),
        ParamRef::SoloB(strip) => format!("{} solo on Cue B", name(strip.into())),
        ParamRef::CueLevel => "the cue level".to_owned(),
        ParamRef::CueLevelB => "the Cue B level".to_owned(),
        ParamRef::Plugin(id, param) => {
            format!("parameter {} of {}", param.0, name(ObjectRef::Fx(id)))
        }
        ParamRef::DcaFader(id) => format!("{} fader", name(ObjectRef::Dca(id))),
        ParamRef::DcaMute(id) => format!("{} mute", name(ObjectRef::Dca(id))),
        ParamRef::MuteGroup(id) => format!("{} switch", name(ObjectRef::MuteGroup(id))),
        ParamRef::Cue(param) => format!("the cue {}", param.words()),
        ParamRef::CueB(param) => format!("the Cue B {}", param.words()),

        ParamRef::Generator(param) => match param {
            GeneratorParam::On => "the generator switch",
            GeneratorParam::Kind => "the generator kind",
            GeneratorParam::Frequency => "the generator frequency",
            GeneratorParam::Level => "the generator level",
        }
        .to_owned(),
        ParamRef::Talkback(param) => match param {
            TalkbackParam::On => "the talkback switch",
            TalkbackParam::Level => "the talkback level",
        }
        .to_owned(),
        ParamRef::AutomixGroup(id, param) => {
            let what = match param {
                lambda_model::AutomixGroupParam::On => "switch",
                lambda_model::AutomixGroupParam::Threshold => "NOM threshold",
                lambda_model::AutomixGroupParam::NomStep => "NOM step",
            };
            format!("{} {what}", name(ObjectRef::AutomixGroup(id)))
        }
        ParamRef::AutomixMember(id, param) => {
            let what = match param {
                lambda_model::AutomixMemberParam::Weight => "automix weight",
                lambda_model::AutomixMemberParam::Bypass => "automix bypass",
                lambda_model::AutomixMemberParam::Chair => "automix chair",
            };
            format!("{} {what}", name(ObjectRef::Channel(id)))
        }
        ParamRef::Preamp(id, param) => {
            let what = (lambda_model::PREAMP_PARAMS.iter())
                .find(|desc| desc.id == param)
                .map_or("value", |desc| desc.name);
            format!(
                "{} preamp model {}",
                name(ObjectRef::Channel(id)),
                what.to_lowercase()
            )
        }
    }
}

/// A model error in words, with the operator names of its objects in
/// place of their IDs.
#[allow(clippy::too_many_lines, reason = "one arm per model error")]
pub fn model_error_text(error: &ModelError, show: Option<&Show>) -> String {
    let name = |object: ObjectRef| object_name(show, &[], object);
    let strip = |strip: StripRef| name(strip.into());
    let bus = |id: BusId| name(ObjectRef::Bus(id));
    let fx = |id: FxId| name(ObjectRef::Fx(id));
    let scene = |id: SceneId| name(ObjectRef::Scene(id));
    let template = |id: TemplateId| name(ObjectRef::Template(id));
    let stream = |id: StreamId| name(ObjectRef::Stream(id));
    let param = |target: ParamRef| param_name(show, target);
    let slot = |slot: InsertSlot| {
        format!(
            "insert {} on {}",
            u16::from(slot.index) + 1,
            strip(slot.strip)
        )
    };
    let io = |channel: IoChannel| u32::from(channel.0) + 1;
    let text = match error {
        ModelError::DuplicateId(object) => {
            format!("Two objects have the ID of {}", name(*object))
        }
        ModelError::NotFound(object) => format!("{} does not exist", name(*object)),
        ModelError::Dangling { from, to } => {
            format!(
                "{} refers to {}, which does not exist",
                name(*from),
                name(*to)
            )
        }
        ModelError::InsertCount { strip: at, count } => format!(
            "{} has {count} insert positions. Every strip has {STRIP_INSERTS}",
            strip(*at)
        ),
        ModelError::NoSuchSlot(at) => format!("{} does not exist", slot(*at)),
        ModelError::SlotOccupied(at) => format!("{} is not empty", slot(*at)),
        ModelError::FxPlacedTwice(id) => {
            format!("{} is in more than one insert position", fx(*id))
        }
        ModelError::FxUnplaced(id) => format!("{} is in no insert position", fx(*id)),
        ModelError::WidthMismatch { fx: id, strip: at } => {
            format!("{} does not have the width of {}", fx(*id), strip(*at))
        }
        ModelError::NoSuchParam(target) => format!("{} does not exist", param(*target)),
        ModelError::WrongValueKind(target) => {
            format!("{} takes another kind of value", param(*target))
        }
        ModelError::OutOfRange { target, value } => {
            format!("{value} is out of range for {}", param(*target))
        }
        ModelError::RampNotAllowed(target) => format!("{} cannot ramp", param(*target)),
        ModelError::NotSceneParam { scene: id, target } => format!(
            "{} stores {}, which scenes do not store",
            scene(*id),
            param(*target)
        ),
        ModelError::TemplateParam {
            template: id,
            position,
            param: number,
        } => {
            let what = show
                .and_then(|show| show.templates.iter().find(|t| t.id == *id))
                .and_then(|t| t.inserts.get(usize::from(*position))?.as_ref())
                .and_then(|fx| fx.kind.params().iter().find(|desc| desc.id.0 == *number))
                .map_or_else(
                    || format!("parameter {number}"),
                    |desc| desc.name.to_owned(),
                );
            format!(
                "{} insert {}: {what} is unknown or out of range",
                template(*id),
                u16::from(*position) + 1
            )
        }
        ModelError::TemplateTooLong {
            template: id,
            positions,
        } => {
            format!(
                "{} has {positions} insert positions, too many",
                template(*id)
            )
        }
        ModelError::BusCycle(buses) => {
            let names: Vec<String> = buses.iter().map(|id| bus(*id)).collect();
            format!("Bus sends make a cycle: {}", names.join(" to "))
        }
        ModelError::BusFanIn {
            bus: id,
            needed,
            available,
        } => format!(
            "{} needs {needed} input connections, its profile has {available}",
            bus(*id)
        ),
        ModelError::DuplicateSend { from, to } => {
            format!("{} has two sends to {}", strip(*from), bus(*to))
        }
        ModelError::DuplicateInputPatch { channel, side } => {
            let side = match side {
                SourceSide::A => "A",
                SourceSide::B => "B",
            };
            format!(
                "{} source {side} is patched twice",
                name(ObjectRef::Channel(*channel))
            )
        }
        ModelError::OutputConflict(output) => format!("Out {} has two sources", io(*output)),
        ModelError::IoChannelRange(first) => format!(
            "The stereo pair at channel {} passes the last I/O channel",
            io(*first)
        ),
        ModelError::DuplicateSceneNumber { scene: id, number } => {
            format!(
                "{} has number {number}, which another scene has",
                scene(*id)
            )
        }
        ModelError::MidiTarget(target) => format!("MIDI cannot set {}", param(*target)),
        ModelError::Position { index, len } => {
            format!("Position {index} is past the end of the list ({len})")
        }
        ModelError::NoSuchSend { from, to } => {
            format!("{} has no send to {}", strip(*from), bus(*to))
        }
        ModelError::DuplicateSetting { scene: id, target } => {
            format!("{} stores {} more than once", scene(*id), param(*target))
        }
        ModelError::StreamRange(id) => {
            format!("{} passes the last AES67 channel", stream(*id))
        }
        ModelError::StreamOverlap { stream: id, other } => {
            format!("{} overlaps {}", stream(*id), stream(*other))
        }
        ModelError::StreamChannels {
            stream: id,
            channels,
            max,
        } => format!(
            "{} has {channels} channels. At this rate and packet time, a packet holds {max}",
            stream(*id)
        ),
        ModelError::SessionName(id) => format!(
            "{} has an empty session name, or another send has the same name",
            stream(*id)
        ),
        ModelError::DuplicateGroup(id) => {
            format!("{} has the multicast group of another send", stream(*id))
        }
        ModelError::PluginData(id) => {
            format!("{} has plug-in data that does not match its kind", fx(*id))
        }
        ModelError::PluginReference(id) => {
            format!("{} names no valid plug-in", fx(*id))
        }
        ModelError::PluginStateSize { fx: id, bytes } => {
            format!("The state of {} has {bytes} bytes, too many", fx(*id))
        }
        ModelError::ShowStateSize(bytes) => format!(
            "The plug-in states of the show have {} MiB together, too many",
            bytes.div_ceil(1024 * 1024)
        ),
        ModelError::TextSize(bytes) => {
            format!("A name or note has {bytes} bytes, too many")
        }
        ModelError::SendFormat { from, to } => format!(
            "{} cannot send to {}: a surround bus sends only to a bus of its own format, a stereo bus or a mono bus",
            name(ObjectRef::Bus(*from)),
            name(ObjectRef::Bus(*to))
        ),
        ModelError::LatencyReserve { fx: id, frames } => format!(
            "The latency reserve of {} is {frames} frames, too large",
            fx(*id)
        ),
        ModelError::TemplatePlugin {
            template: id,
            position,
        } => format!(
            "{} insert {} holds a plug-in. Templates hold built-in effects only",
            template(*id),
            u16::from(*position) + 1
        ),
        ModelError::LayerColumns { layer, columns } => format!(
            "{} has {columns} columns, at most {MAX_LAYER_COLUMNS}",
            name(ObjectRef::Layer(*layer))
        ),
        ModelError::TooManyLayers(count) => {
            format!("the show has {count} layers, at most {MAX_LAYERS}")
        }
        ModelError::SceneLocked(id) => format!(
            "{} is locked. Unlock it to update it, change its scope or remove it",
            scene(*id)
        ),
        ModelError::OscTargets => format!(
            "the OSC targets are more than {} or their names are empty or repeat",
            lambda_model::MAX_OSC_TARGETS
        ),
        ModelError::MainColumns => format!(
            "the main section needs 1 to {} columns, each once",
            lambda_model::MAX_MAIN_COLUMNS
        ),
        ModelError::TooManyDcas(count) => {
            format!("the show has {count} DCA groups, at most {MAX_DCAS}")
        }
        ModelError::TooManyMuteGroups(count) => {
            format!("the show has {count} mute groups, at most {MAX_MUTE_GROUPS}")
        }
        ModelError::DuplicateMember { group, strip } => format!(
            "{} lists {} twice",
            name(ObjectRef::from(*group)),
            name((*strip).into())
        ),
        ModelError::KeyKind(id) => format!("{} cannot take a side-chain key", fx(*id)),
        ModelError::KeyCycle(id) => {
            format!("The side-chain key of {} makes a loop", fx(*id))
        }
        ModelError::TooManySoftKeys(count) => {
            format!("the show has {count} soft keys, at most {MAX_SOFT_KEYS}")
        }
        ModelError::LoudnessTaps(count) => format!(
            "the show meters {count} taps or one tap twice; at most {MAX_LOUDNESS_TAPS}, each once"
        ),
        ModelError::LoudnessMark => "a loudness target or true-peak limit is out of range".into(),
        ModelError::SoftKeyAction(id) => format!(
            "the action of {} does not fit its target",
            name(ObjectRef::SoftKey(*id))
        ),
        ModelError::SignalBus { signal, bus } => format!(
            "{} feeds {}, which does not exist",
            signal_name(*signal),
            name(ObjectRef::Bus(*bus))
        ),
        ModelError::DuplicateSignalBus { signal, bus } => format!(
            "{} lists {} twice",
            signal_name(*signal),
            name(ObjectRef::Bus(*bus))
        ),
        ModelError::FxRule(id) => format!(
            "A scope names {} twice, or with a group other than Inserts",
            fx(*id)
        ),
        ModelError::PreampTarget(id) => format!(
            "{} names an input that another preamp names",
            name(ObjectRef::Preamp(*id))
        ),
        ModelError::PreampRange(id) => {
            format!(
                "A value of {} is out of range",
                name(ObjectRef::Preamp(*id))
            )
        }
        ModelError::ObjectTaken { renderer, number } => format!(
            "Another channel already is object {number} of {}",
            name(ObjectRef::Renderer(*renderer))
        ),
        ModelError::Renderers(count) => format!(
            "the show has {count} object renderers, at most {}",
            lambda_model::MAX_RENDERERS
        ),
        ModelError::PreampLink(id) => format!(
            "The engine inputs linked to {} are not valid",
            name(ObjectRef::Preamp(*id))
        ),
        ModelError::LinkTaken(input) => {
            format!("Input {} is already linked to another preamp", io(*input))
        }
        ModelError::PreampDriver(id) => format!(
            "The driver or device of {} is not valid",
            name(ObjectRef::Preamp(*id))
        ),
        ModelError::TooManyAutomixGroups(count) => format!(
            "the show has {count} automix groups, at most {}",
            lambda_model::MAX_AUTOMIX_GROUPS
        ),
        ModelError::AutomixMembers(id) => format!(
            "{} has more than {} members",
            name(ObjectRef::AutomixGroup(*id)),
            lambda_model::MAX_AUTOMIX_MEMBERS
        ),
        ModelError::AutomixChannel(id) => format!(
            "{} is in more than one automix group",
            name(ObjectRef::Channel(*id))
        ),
        ModelError::DuplicateStripSetting {
            scene: at,
            strip: on,
        } => format!(
            "{} stores the name or the groups of {} twice",
            scene(*at),
            strip(*on)
        ),
        ModelError::TooManyScenes(count) => format!(
            "This show holds {count} scenes, and a show holds at most {}. Remove a scene first",
            lambda_model::MAX_SCENES
        ),
        ModelError::SceneDataSize(bytes) => format!(
            "This show holds the most stored scene values that a show can hold ({} MiB, at most {} MiB). Remove scenes, or store scenes with a smaller scope",
            bytes.div_ceil(1024 * 1024),
            lambda_model::MAX_SHOW_SCENE_BYTES / (1024 * 1024)
        ),
        ModelError::TooManyCueLists(count) => format!(
            "the show has {count} cue lists, at most {}",
            lambda_model::MAX_CUE_LISTS
        ),
        ModelError::CueList(id) => format!(
            "{} has more than {} cues, or a cue twice",
            name(ObjectRef::CueList(*id)),
            lambda_model::MAX_CUES
        ),
        ModelError::CuePointers => {
            "The next cue is not in the active cue list. Choose the next cue again".to_owned()
        }
        ModelError::SceneAction(id) => format!(
            "{} has an action that a scene cannot run: a scene step, a surface key or soundcheck, or one whose target is gone (at most {} actions)",
            scene(*id),
            lambda_model::MAX_SCENE_ACTIONS
        ),
        ModelError::SceneData(id) => format!(
            "The stored values of {} are missing or damaged. Update the scene to store them again",
            scene(*id)
        ),
        ModelError::SoloInPlaceHeld(cue) => format!(
            "Solo in place is armed on {}. One cue bus at a time holds it: disarm it there first",
            cue.name()
        ),
        ModelError::TooManyGangs(count) => format!(
            "the show has {count} gangs, at most {}",
            lambda_model::MAX_GANGS
        ),
        ModelError::GangMember(id) => {
            format!("{} is in more than one gang", name(ObjectRef::Channel(*id)))
        }
        ModelError::PhantomNotAlone(id) => format!(
            "Phantom power of {} changes only on its own held press",
            name(ObjectRef::Preamp(*id))
        ),
        ModelError::TooManyAlignmentGroups(count) => format!(
            "the show has {count} alignment groups, at most {}",
            lambda_model::MAX_ALIGNMENT_GROUPS
        ),
        ModelError::FixedLatency(us) => format!(
            "a fixed latency of {:.2} ms is over {} ms",
            f64::from(*us) / 1000.0,
            lambda_model::MAX_FIXED_LATENCY_US / 1000
        ),
        ModelError::NotPatched(output) => format!("Out {} has no source", io(*output)),
    };
    capitalized(text)
}

/// The generator or talkback in words, in a sentence.
fn signal_name(signal: Signal) -> &'static str {
    match signal {
        Signal::Generator => "the generator",
        Signal::Talkback => "talkback",
    }
}

/// `text` with its first letter in upper case, as a sentence starts.
pub fn capitalized(text: String) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_lowercase() => first.to_uppercase().chain(chars).collect(),
        _ => text,
    }
}

/// One rejection reason in words: the limit and the numbers.
pub fn reason_text(reason: &Reason) -> String {
    let (needed, available) = (reason.needed, reason.available);
    #[allow(
        clippy::cast_precision_loss,
        reason = "nanoseconds per block are small"
    )]
    let ms = |ns: u64| ns as f64 / 1_000_000.0;
    match reason.limit {
        Limit::DspBudget => format!(
            "DSP budget: needs {:.2} ms per block, the budget is {:.2} ms",
            ms(needed),
            ms(available)
        ),
        Limit::IoChannels => format!("I/O channels: needs {needed}, the backend has {available}"),
        Limit::BusInputs => {
            format!("Bus inputs: needs {needed} connections, the profile has {available}")
        }
        Limit::Rate => format!("Rate: this engine does not run {needed} Hz"),
        Limit::Aes67 => "AES67: this engine does not run AES67".to_owned(),
        Limit::Racks => format!("Plug-in racks: needs {needed}, the engine runs {available}"),
        Limit::RackPlugins => {
            format!("Plug-ins in one rack: needs {needed}, a rack holds {available}")
        }
        Limit::RackBlock => {
            format!("Plug-in racks: the block is {needed} frames, racks run at most {available}")
        }
        Limit::PluginPlatform => {
            format!("Plug-in platform: not qualified at {needed}-frame blocks")
        }
        Limit::RackWindow => format!(
            "Plug-in rack time: needs {:.3} ms per block, the rack has {:.3} ms. Lower the rack time in Setup, Engine, Plug-ins",
            ms(needed),
            ms(available)
        ),
        Limit::PluginWorkers => {
            format!("Plug-in workers: needs {needed}, the engine allows {available}")
        }
        Limit::PluginCores => "Plug-in cores: no core is set for plug-in workers".to_owned(),
        Limit::VmPorts => {
            format!("Plug-in VM: needs {needed} VM racks, the VM has {available} ports")
        }
        Limit::PluginCost => format!(
            "Plug-in CPU: the imported costs need {:.3} ms per block, the rack has {:.3} ms. Use a larger block or fewer plug-ins in this rack, or clear the imported cost in Setup, Engine, Plug-ins",
            ms(needed),
            ms(available)
        ),
        Limit::Message => format!(
            "Show size: the show would need a {} KiB message, a message holds {} KiB",
            needed.div_ceil(1024),
            available / 1024
        ),
        Limit::BusFormat => format!(
            "Bus format: this engine does not run a {needed}-channel bus (it runs up to {available} channels). Change the bus format"
        ),
    }
}

/// The words of a notice: one line for the banner, and every detail
/// for the details popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeText {
    /// The title, in the fault colour.
    pub title: &'static str,
    /// What the banner says: the first reason, with at most two object
    /// names.
    pub line: String,
    /// Every reason in full, one per entry. Never empty.
    pub details: Vec<String>,
}

/// The object names that the banner lists before it counts the rest.
const LINE_NAMES: usize = 2;

impl NoticeText {
    /// The words of `notice`, with object names from `show`.
    pub fn of(notice: &Notice, show: Option<&Show>) -> Self {
        let (title, message) = match notice {
            Notice::Rejected(rejection) => return Self::rejection(rejection, show),
            Notice::Note { title, line, .. } => (*title, line.clone()),
            Notice::Invalid(error) => ("Not valid", model_error_text(error, show)),
            Notice::Stale => (
                "Not applied",
                "Another client changed the show first. Try again.".to_owned(),
            ),
            Notice::Failed(failure) => (
                "Failed",
                match failure {
                    Failure::ShowNotFound => "No stored show has this ID.",
                    Failure::ShowChanged => {
                        "The show changed while this was saved or loaded. Nothing changed; try again."
                    }
                    Failure::AutosaveGone => {
                        "That autosave is gone: the engine wrote newer ones since the list. Pick one again."
                    }
                    Failure::Storage => "The engine could not store or read the show.",
                    Failure::ChunkOrder => "The transfer is out of order.",
                    Failure::BadDocument => "The document is not a show this engine reads.",
                    Failure::Unsupported => "The request has a value this engine does not support.",
                    Failure::NotInControl => {
                        "This engine is not in control. Edit the engine whose audio plays."
                    }
                    Failure::NotProtected => "This engine has no redundancy role.",
                    Failure::NotSwitched => "The Tunnel master has not switched the group.",
                    Failure::NoMaster => "The engine could not reach the Tunnel master.",
                    Failure::PresetNotFound => "No preset has this ID.",
                    Failure::ReadOnly => "A factory preset cannot change.",
                    Failure::NothingToRecall => "There is no next scene, or no recall to undo.",
                    Failure::PatchChanged => "The patch changed. Look at the list again.",
                    Failure::Soundcheck => {
                        "The virtual soundcheck is on: Return to live first. No source changed."
                    }
                    Failure::NotInList => {
                        "The active cue list does not hold that scene or cue. Nothing changed."
                    }
                    Failure::NotNext => {
                        "The next scene changed before Go arrived. Nothing was recalled; check Go and press it again."
                    }
                    Failure::NoVm => "This engine has no Windows plug-in VM.",
                    Failure::VmControl => "The engine could not reach the Windows plug-in VM.",
                    Failure::TooLarge => "The answer is larger than one message.",
                    Failure::StateNotFound => {
                        "The engine no longer has this plug-in state. Copy the effect or read the preset again."
                    }
                    Failure::UploadBusy => {
                        "The engine takes no more uploads now. Try again when the others end."
                    }
                    Failure::UploadExpired => {
                        "The upload stopped for too long and was dropped. Send it again."
                    }
                    Failure::ViewOnly => {
                        "This client may only view. A client with full control can change its access in Setup, Clients."
                    }
                    Failure::MixOnly => {
                        "This client may change only the sends into its mix and the mix's fader and mute."
                    }
                }
                .to_owned(),
            ),
            Notice::PeerNotReady(reasons) => (
                "Not handed over",
                if reasons.is_empty() {
                    "The other engine does not follow this engine.".to_owned()
                } else {
                    let reasons: Vec<String> = reasons.iter().map(not_ready_text).collect();
                    format!("The other engine is not ready: {}.", reasons.join("; "))
                },
            ),
            Notice::Refused(reason) => (
                "Refused",
                match reason {
                    RefusalReason::UnsupportedVersion => ConnectError::Version.text(),
                    RefusalReason::Unauthorized => "This client is not paired with the engine.",
                }
                .to_owned(),
            ),
        };
        Self {
            title,
            line: message.clone(),
            details: vec![message],
        }
    }

    fn rejection(rejection: &Rejection, show: Option<&Show>) -> Self {
        let edits = &rejection.edits;
        let reasons = &rejection.rejected.reasons;
        Self {
            title: "Not admitted",
            line: reasons
                .first()
                .map(|first| named_reason(first, show, edits, LINE_NAMES))
                .unwrap_or_default(),
            details: reasons
                .iter()
                .map(|each| named_reason(each, show, edits, usize::MAX))
                .collect(),
        }
    }

    /// True if the line shows less than the details.
    pub fn has_more(&self) -> bool {
        self.details.len() > 1 || self.details.first() != Some(&self.line)
    }
}

/// One reason in words with the operator names of its objects: `DSP
/// budget: …. Change Vox and Bass`. After `shown` names the rest is a
/// count.
fn named_reason(reason: &Reason, show: Option<&Show>, edits: &[Edit], shown: usize) -> String {
    let names: Vec<String> = reason
        .objects
        .iter()
        .map(|object| object_name(show, edits, *object))
        .collect();
    if names.is_empty() {
        reason_text(reason)
    } else {
        format!(
            "{}. Change {}",
            reason_text(reason),
            name_list(&names, shown)
        )
    }
}

/// Reasons on one line, for a host notice such as a stored show that the
/// engine does not admit: the first reason with at most two object names,
/// then a count of the other reasons. Names come from `show`.
pub fn reasons_line(reasons: &[Reason], show: Option<&Show>) -> String {
    let Some(first) = reasons.first() else {
        return String::new();
    };
    let line = named_reason(first, show, &[], LINE_NAMES);
    match reasons.len() - 1 {
        0 => line,
        1 => format!("{line}. 1 more reason"),
        more => format!("{line}. {more} more reasons"),
    }
}

/// The notices of an engine's host report, `age` seconds after it came:
/// an engine fault or else a clock wait or a PTP clock without a
/// grandmaster, a show that does not run, and failed MIDI and OSC inputs. Names come from `show`. With `local`, this
/// process hosts the engine, so a fault offers
/// [`NoticeAction::RestartEngine`]; a remote engine restarts on its own
/// machine.
pub fn report_notices(
    report: &HostReport,
    age: f64,
    show: Option<&Show>,
    local: bool,
) -> Vec<HostNotice> {
    let mut notices = Vec::new();
    if let Some(fault) = &report.fault {
        let message = match fault {
            HostFault::Dsp { retry_ms } => {
                let left = (f64::from(*retry_ms) / 1_000.0 - age).ceil();
                if left > 0.0 {
                    format!("A DSP task failed. The engine restarts in {left:.0} s.")
                } else {
                    "A DSP task failed. The engine is restarting.".to_owned()
                }
            }
            HostFault::DspHalted if local => {
                "DSP tasks failed too often. The engine stays down until a restart.".to_owned()
            }
            HostFault::DspHalted => "DSP tasks failed too often. The engine stays down until \
                 it is restarted on its machine."
                .to_owned(),
            // The reason is the host's error, which says what did not start.
            HostFault::Start(reason) => {
                format!("{}. The host tries again.", capitalized(reason.clone()))
            }
        };
        notices.push(HostNotice {
            level: NoticeLevel::Fault,
            title: "Engine",
            message,
            actions: local
                .then_some(NoticeAction::RestartEngine)
                .into_iter()
                .collect(),
        });
    } else if let ClockReport::Waiting(reason) = &report.clock {
        notices.push(HostNotice {
            level: NoticeLevel::Warn,
            title: "Audio",
            message: format!("Waiting for the clock: {reason}. Controls work; audio is silent."),
            actions: Vec::new(),
        });
    } else if let Some(aes67) = &report.aes67 {
        let message = match aes67.ptp {
            PtpState::Unlocked => Some("No PTP lock yet. Controls work; audio is silent."),
            PtpState::Holdover => {
                Some("The grandmaster is gone. The clock keeps its last rate until it returns.")
            }
            PtpState::Following | PtpState::Master => None,
        };
        if let Some(message) = message {
            notices.push(HostNotice {
                level: NoticeLevel::Warn,
                title: "PTP",
                message: message.to_owned(),
                actions: Vec::new(),
            });
        }
    }
    if let Some(recovery) = &report.recovery {
        notices.push(recovery_notice(recovery, show));
    }
    if let Some(fault) = &report.recall {
        notices.push(recall_notice(fault, show));
    }
    if !report.unadmitted.is_empty() {
        notices.push(unadmitted_notice(&report.unadmitted, show));
    }
    for (title, input) in [("MIDI input", &report.midi), ("OSC input", &report.osc)] {
        if let InputReport::Failed(reason) = input {
            notices.push(HostNotice {
                level: NoticeLevel::Warn,
                title,
                message: reason.clone(),
                actions: Vec::new(),
            });
        }
    }
    subsystem_notices(report, show, &mut notices);
    if let Some(notice) = report.redundancy.as_ref().and_then(redundancy_notice) {
        notices.push(notice);
    }
    notices
}

/// The notice of a show that the engine does not admit. For the DSP budget
/// it says what gives room, with Setup and "Measure again" (a wrong cost
/// table is the other cause), and names the objects only when they are at
/// most half of the show's strips and FX: a list of most of the show does
/// not say what to change. Other limits name their objects.
fn unadmitted_notice(reasons: &[Reason], show: Option<&Show>) -> HostNotice {
    let budget = reasons
        .iter()
        .position(|reason| reason.limit == Limit::DspBudget);
    let Some(index) = budget else {
        return HostNotice {
            level: NoticeLevel::Fault,
            title: "Show",
            message: format!(
                "Cannot run on this engine; audio is silent. {}",
                reasons_line(reasons, show)
            ),
            actions: Vec::new(),
        };
    };
    #[allow(
        clippy::cast_precision_loss,
        reason = "nanoseconds per block are small"
    )]
    let ms = |ns: u64| ns as f64 / 1_000_000.0;
    let reason = &reasons[index];
    let costed = show.map_or(0, |show| {
        show.channels.len() + show.buses.len() + show.fx.len()
    });
    let change = if reason.objects.len() * 2 <= costed {
        let names: Vec<String> = (reason.objects.iter())
            .map(|object| object_name(show, &[], *object))
            .collect();
        format!(" Change {}.", name_list(&names, LINE_NAMES))
    } else {
        String::new()
    };
    let mut message = format!(
        "Audio is silent. DSP budget: the show needs {:.2} ms per block and the budget is \
         {:.2} ms.{change} A larger block, more workers or a higher budget give more room \
         (Setup, Engine).",
        ms(reason.needed),
        ms(reason.available)
    );
    let others: Vec<Reason> = (reasons.iter())
        .enumerate()
        .filter(|(at, _)| *at != index)
        .map(|(_, other)| other.clone())
        .collect();
    if !others.is_empty() {
        let _ = write!(message, " Also: {}.", reasons_line(&others, show));
    }
    HostNotice {
        level: NoticeLevel::Fault,
        title: "Show",
        message,
        actions: vec![NoticeAction::OpenSetup, NoticeAction::MeasureCosts],
    }
}

/// The notice of a running show that did not load at the host's start:
/// why, which show runs now, and where the file is. It stays until an
/// operator dismisses it, for every client.
fn recovery_notice(recovery: &ShowRecovery, show: Option<&Show>) -> HostNotice {
    let name = show.map_or_else(String::new, |show| format!(" \"{}\"", show.name));
    let repaired = !recovery.lost_scenes.is_empty();
    let runs = match (recovery.generation, repaired) {
        (Some(generation), false) => format!("Autosave {generation}{name} runs in its place"),
        (Some(generation), true) => format!("Autosave {generation}{name} runs, repaired"),
        (None, true) => format!("The last running show{name} runs, repaired"),
        (None, false) => format!("No autosave loaded: a new show{name} runs"),
    };
    let lost = if repaired {
        let names: Vec<String> = (recovery.lost_scenes.iter())
            .map(|id| {
                (show.and_then(|show| show.scene(*id).ok())).map_or_else(
                    || "a scene".to_owned(),
                    |scene| format!("{} {}", scene.number, scene.name),
                )
            })
            .collect();
        let (scenes, its, recall) = if names.len() == 1 {
            ("Scene", "its", "it recalls")
        } else {
            ("Scenes", "their", "they recall")
        };
        let names = name_list(&names, LINE_NAMES);
        format!(" {scenes} {names} lost {its} stored values: {recall} nothing until updated.")
    } else {
        String::new()
    };
    let kept = match recovery.moved.as_slice() {
        [] => "The engine could not move the file aside.".to_owned(),
        [file] => format!("The file is kept at {file}."),
        [file, rest @ ..] => format!(
            "The file is kept at {file}, with {} older autosave{} that did not load.",
            rest.len(),
            if rest.len() == 1 { "" } else { "s" }
        ),
    };
    HostNotice {
        level: NoticeLevel::Fault,
        title: "Show",
        // The outcome first (what runs now, what lost values), then why
        // and where the file is: a narrow banner shows the outcome.
        message: format!(
            "{runs}.{lost} The last running show did not load ({}). {kept}",
            recovery.reason
        ),
        actions: vec![NoticeAction::DismissRecovery],
    }
}

/// The notice of a ramped recall whose end values did not all apply: the
/// scene and the first values that did not change, by name. It lasts until
/// the next recall.
fn recall_notice(fault: &RecallFault, show: Option<&Show>) -> HostNotice {
    let scene = match fault.scene {
        Some(id) => show.and_then(|show| show.scene(id).ok()).map_or_else(
            || "The last scene".to_owned(),
            |scene| format!("Scene {} {}", scene.number, scene.name),
        ),
        None => "The undo of the last recall".to_owned(),
    };
    let names: Vec<String> = (fault.sets.iter().take(3))
        .map(|set| param_name(show, set.target))
        .collect();
    let more = match fault.sets.len().saturating_sub(names.len()) {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    // Source switches that the virtual soundcheck held.
    let held = show.is_some_and(|show| {
        fault
            .sets
            .iter()
            .all(|set| show.soundcheck_holds(&set.target))
    });
    let why = if held {
        "the virtual soundcheck keeps every source as you set it"
    } else {
        "the show changed during its ramp"
    };
    let unsent = match fault.unsent.as_slice() {
        [] => String::new(),
        [only] => format!(" Not sent: {only}."),
        [first, rest @ ..] => format!(" Not sent: {first} (+{} more).", rest.len()),
    };
    let message = if fault.sets.is_empty() {
        format!("{scene} applied.{unsent}")
    } else {
        format!(
            "{scene} did not change {}{more}: {why}. The rest of the scene applied.{unsent}",
            names.join(", ")
        )
    };
    HostNotice {
        level: NoticeLevel::Warn,
        title: "Scene",
        message,
        actions: Vec::new(),
    }
}

/// Notices for plug-in racks in fallback, Windows VM faults, stopped or
/// changed preamp drivers, and object renderer send errors. Each category
/// emits at most one banner so simultaneous faults never flood the screen.
fn subsystem_notices(report: &HostReport, show: Option<&Show>, notices: &mut Vec<HostNotice>) {
    let fallbacks: Vec<_> = report
        .racks
        .iter()
        .filter_map(|rack| match rack.state {
            lambda_protocol::RackState::Fallback(fault) => Some((rack, fault)),
            _ => None,
        })
        .collect();
    if let Some(&(first, fault)) = fallbacks.first() {
        let names: Vec<String> = (first.fx.iter())
            .map(|id| object_name(show, &[], ObjectRef::Fx(*id)))
            .collect();
        let who = if names.is_empty() {
            "A plug-in rack".to_owned()
        } else {
            names.join(", ")
        };
        let extra = match fallbacks.len() - 1 {
            0 => String::new(),
            n => format!(" (+{n} more)"),
        };
        notices.push(HostNotice {
            level: NoticeLevel::Fault,
            title: "Plug-in",
            message: format!(
                "{who} is in fallback ({}): dry audio only.{extra}",
                super::plugin::rack_fault_text(fault)
            ),
            actions: Vec::new(),
        });
    }
    if let Some(notice) = report.vm.as_ref().and_then(vm_notice) {
        notices.push(notice);
    }
    let driver_issues: Vec<String> = report
        .drivers
        .iter()
        .filter_map(|driver| {
            let name = if driver.title.is_empty() {
                driver.name.as_str()
            } else {
                driver.title.as_str()
            };
            match &driver.state {
                lambda_protocol::DriverState::Stopped(why) => {
                    Some(format!("{name} stopped: {why}."))
                }
                lambda_protocol::DriverState::Changed => Some(format!(
                    "{name} changed on disk: turn it on again in Setup, Audio, Preamp drivers."
                )),
                _ => None,
            }
        })
        .collect();
    if let Some(first) = driver_issues.first() {
        let extra = match driver_issues.len() - 1 {
            0 => String::new(),
            n => format!(" (+{n} more in Setup, Audio, Preamp drivers)"),
        };
        notices.push(HostNotice {
            level: NoticeLevel::Warn,
            title: "Preamp driver",
            message: format!("{first}{extra}"),
            actions: Vec::new(),
        });
    }
    let renderer_errors: Vec<_> = report
        .renderers
        .iter()
        .filter(|renderer| renderer.errors > 0)
        .collect();
    if let Some(&first) = renderer_errors.first() {
        let name = object_name(show, &[], ObjectRef::Renderer(first.renderer));
        let last = first.last_error.as_deref().unwrap_or("unknown");
        let extra = match renderer_errors.len() - 1 {
            0 => String::new(),
            n => format!(" (+{n} more in Setup, Control, OSC)"),
        };
        notices.push(HostNotice {
            level: NoticeLevel::Warn,
            title: "Renderer",
            message: format!("{name}: {} send errors ({last}).{extra}", first.errors),
            actions: Vec::new(),
        });
    }
}

/// Banner notice for a Windows VM failure, pending update or dead ports.
fn vm_notice(vm: &lambda_protocol::VmReport) -> Option<HostNotice> {
    if vm.state == lambda_protocol::VmState::Failed {
        return Some(HostNotice {
            level: NoticeLevel::Fault,
            title: "Windows VM",
            message:
                "The Windows VM failed. VM plug-ins pass dry audio until you restart it in Setup, Engine, Plug-ins."
                    .to_owned(),
            actions: Vec::new(),
        });
    }
    if vm.update_needed {
        return Some(HostNotice {
            level: NoticeLevel::Warn,
            title: "Windows VM",
            message:
                "The Windows VM needs a restart for an update. VM plug-ins pass dry audio until then."
                    .to_owned(),
            actions: Vec::new(),
        });
    }
    if !vm.dead_ports.is_empty() {
        let ports: Vec<String> = vm.dead_ports.iter().map(u16::to_string).collect();
        return Some(HostNotice {
            level: NoticeLevel::Warn,
            title: "Windows VM",
            message: format!(
                "VM port{} {} dead. Restart the VM in Setup, Engine to free them.",
                if ports.len() == 1 { "" } else { "s" },
                ports.join(", ")
            ),
            actions: Vec::new(),
        });
    }
    None
}

/// The notice of an engine in a protected group: one that follows, a
/// backup in control (with the return to the main once the main is
/// ready), and a main whose backup is not ready. A main in control with a
/// ready backup has none. What the pair cannot protect shows in the top
/// bar, so the notice does not repeat it.
fn redundancy_notice(report: &RedundancyReport) -> Option<HostNotice> {
    let reasons = |reasons: &[NotReady]| {
        let reasons: Vec<String> = reasons.iter().map(not_ready_text).collect();
        reasons.join("; ")
    };
    let mut action = None;
    let message = match (report.state, report.side, report.peer.as_deref()) {
        (RedundancyState::Following, ..) if report.not_ready.is_empty() => {
            "Following the engine in control, ready. It accepts no edits; edit the engine in \
             control."
                .to_owned()
        }
        (RedundancyState::Following, ..) => format!(
            "Following the engine in control, not ready: {}. It accepts no edits; edit the \
             engine in control.",
            reasons(&report.not_ready)
        ),
        (RedundancyState::InControl, ProtectSide::Main, Some([])) => return None,
        (RedundancyState::InControl, ProtectSide::Main, None) => {
            "No protection: the backup engine does not follow this engine.".to_owned()
        }
        (RedundancyState::InControl, ProtectSide::Main, Some(peer)) => {
            format!("The backup engine is not ready: {}.", reasons(peer))
        }
        (RedundancyState::InControl, ProtectSide::Backup, Some([])) => {
            action = Some(NoticeAction::ReturnToMain);
            "The backup engine is in control after a takeover. The main follows it and is \
             ready."
                .to_owned()
        }
        (RedundancyState::InControl, ProtectSide::Backup, None) => {
            "The backup engine is in control after a takeover. The main does not follow it."
                .to_owned()
        }
        (RedundancyState::InControl, ProtectSide::Backup, Some(peer)) => format!(
            "The backup engine is in control after a takeover. The main is not ready: {}.",
            reasons(peer)
        ),
    };
    Some(HostNotice {
        level: NoticeLevel::Warn,
        title: "Redundancy",
        message,
        actions: action.into_iter().collect(),
    })
}

/// Why an engine that follows is not ready, in a few words.
fn not_ready_text(reason: &NotReady) -> String {
    match reason {
        NotReady::Link(reason) => format!("no link to the other engine ({reason})"),
        NotReady::Syncing => "it waits for the show of the engine in control".to_owned(),
        NotReady::Diverged(reason) => format!("a change did not apply ({reason})"),
        NotReady::Inventory => "the engines run different FX kinds".to_owned(),
        NotReady::Latency { control, own } => {
            format!("its latency is {own} samples, the other engine's {control}")
        }
        NotReady::Inputs => "its inputs are not valid".to_owned(),
        NotReady::States(count) => format!("it fetches {count} plug-in states"),
        NotReady::GroupLatency {
            group: _,
            control,
            own,
        } => format!("an alignment group's latency is {own} samples, the other engine's {control}"),
        NotReady::PluginMissing(name) => format!("it does not have the plug-in {name}"),
        NotReady::PluginFallback(name) => {
            format!(
                "its plug-in {name} plays dry (it starts or recovers, quarantine, failed worker \
                 or no runtime)"
            )
        }
        NotReady::PluginVersion { name, control, own } => {
            format!("it runs {name} {own}, the engine in control {control}")
        }
        NotReady::PluginOnlyHere(name) => {
            format!("only it has the plug-in {name}; the engine in control plays it dry")
        }
    }
}

/// Names as a list: `Vox`, `Vox and Bass`, `Vox, Bass and Keys`. After
/// `shown` names the rest is a count: `Vox, Bass and 10 more`.
fn name_list(names: &[String], shown: usize) -> String {
    if names.len() > shown.saturating_add(1) {
        let (listed, rest) = names.split_at(shown);
        return format!("{} and {} more", listed.join(", "), rest.len());
    }
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [listed @ .., last] => format!("{} and {last}", listed.join(", ")),
    }
}

/// Paints one banner in `ui`'s rectangle: a rounded card in the tint of
/// `title_token`, `title` in that colour, then `message`, cut with an
/// ellipsis before the actions that `add_actions` adds from the right. A
/// hover on a cut message shows it whole.
fn line(
    ui: &mut Ui,
    title: &str,
    title_token: Token,
    message: &str,
    add_actions: impl FnOnce(&mut Ui),
) {
    let full = ui.max_rect();
    let banner = egui::Rect::from_min_max(
        full.min + egui::vec2(space::S12, space::S6),
        full.max - egui::vec2(space::S12, 0.0),
    );
    ui.painter()
        .rect_filled(banner, radius::CARD, title_token.tint().color());
    ui.painter().rect_stroke(
        banner,
        radius::CARD,
        egui::Stroke::new(HAIRLINE, title_token.color().gamma_multiply(0.3)),
        egui::StrokeKind::Inside,
    );
    let rect = banner.shrink2(egui::vec2(space::S12, 0.0));
    let mut actions = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    actions.spacing_mut().item_spacing.x = space::S8;
    add_actions(&mut actions);
    // A banner two lines high wraps its message to two lines; a message
    // that does not fit gets Details, which shows it whole.
    let rows: usize = if rect.height() >= 2.0 * LINE + space::S8 {
        2
    } else {
        1
    };
    let title_width = galley_width(ui, title, Role::Strong);
    #[allow(clippy::cast_precision_loss, reason = "one or two rows")]
    let room = (actions.min_rect().left() - rect.left() - title_width - space::S24) * rows as f32;
    if galley_width(ui, message, Role::Body) > room {
        let details = action(&mut actions, "Details", true, false);
        egui::Popup::menu(&details).show(|ui| {
            ui.set_max_width(360.0);
            ui.label(egui::RichText::new(message).font(Role::Body.font()));
        });
    }
    let actions_left = actions.min_rect().left();
    // The title ends before the actions, cut when it must be.
    let title_rect = paint_text(
        ui,
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        title,
        Role::Strong,
        title_token,
        (actions_left - rect.left() - space::S12).max(0.0),
    );
    let left = title_rect.right() + space::S12;
    // A banner two lines high wraps its message to two lines.
    let mut job = egui::text::LayoutJob::simple(
        message.to_owned(),
        Role::Body.font(),
        Token::Text.color(),
        (actions_left - left - space::S12).max(0.0),
    );
    job.wrap.max_rows = rows;
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    let message_rect =
        Align2::LEFT_CENTER.anchor_size(Pos2::new(left, rect.center().y), galley.size());
    ui.painter()
        .galley(message_rect.min, galley, Token::Text.color());
    if elided {
        ui.interact(message_rect, ui.id().with("message"), Sense::hover())
            .hint(message);
    }
}

/// The width of `text` on one line in `role`.
fn galley_width(ui: &Ui, text: &str, role: Role) -> f32 {
    crate::theme::widgets::galley(ui, text, role, Token::Text, f32::INFINITY)
        .size()
        .x
}

/// The notice banner: the title in the fault colour (a note of the UI in
/// the info colour, or the warn colour when it refused), the first reason,
/// and at the right Dismiss and, when the line does not show everything,
/// an action that opens [`Overlay::Reasons`]. Returns true when the
/// operator dismisses the notice.
pub fn fault_line(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    others: &[&HostNotice],
) -> (bool, Option<NoticeAction>) {
    let Some(notice) = cx.mirror.notice() else {
        return (false, None);
    };
    let text = NoticeText::of(notice, cx.mirror.show());
    let token = token(level(notice));
    let mut dismissed = false;
    let mut open = None;
    let mut other = None;
    line(ui, text.title, token, &text.line, |actions| {
        other = more(actions, others);
        dismissed = action(actions, "Dismiss", true, false).clicked();
        if text.has_more() {
            let label = match text.details.len() - 1 {
                0 => "Details".to_owned(),
                1 => "1 more reason".to_owned(),
                more => format!("{more} more reasons"),
            };
            let response = dim_action(actions, &label);
            if response.clicked() {
                open = Some(response.rect.left_bottom());
            }
        }
    });
    if let Some(pos) = open {
        cx.view.overlay = Some((Overlay::Reasons, pos));
    }
    (dismissed, other)
}

/// The level of a notice of the mirror: a note of the UI is info (a
/// warning when it refused), anything else a fault.
pub fn level(notice: &Notice) -> NoticeLevel {
    match notice {
        Notice::Note { refused: false, .. } => NoticeLevel::Info,
        Notice::Note { refused: true, .. } => NoticeLevel::Warn,
        _ => NoticeLevel::Fault,
    }
}

/// The colour of a notice title at `level`.
fn token(level: NoticeLevel) -> Token {
    match level {
        NoticeLevel::Fault => Token::Fault,
        NoticeLevel::Warn => Token::Warn,
        NoticeLevel::Info => Token::Info,
    }
}

/// A banner for a notice of the program around the app, with its
/// action at the right. Returns the action when the operator clicks it.
pub fn host_line(ui: &mut Ui, notice: &HostNotice) -> Option<NoticeAction> {
    let mut clicked = None;
    line(
        ui,
        notice.title,
        token(notice.level),
        &notice.message,
        |actions| clicked = notice_actions(actions, notice),
    );
    clicked
}

/// The actions of `notice`, each a button; returns the one that the
/// operator clicks. The confirm of a two-step action shows armed.
fn notice_actions(ui: &mut Ui, notice: &HostNotice) -> Option<NoticeAction> {
    let mut clicked = None;
    for &kind in &notice.actions {
        let armed = kind == NoticeAction::ConfirmMeasure;
        if action(ui, kind.label(), true, armed).clicked() {
            clicked = Some(kind);
        }
    }
    clicked
}

/// What an operator did on a [`compact_line`].
pub enum Compact {
    /// The action of a notice.
    Act(NoticeAction),
    /// Put the notice with this [`key`] away.
    Hide(String),
    /// Show the put-away notice with this [`key`] again.
    Show(String),
}

/// A notice's identity for putting it away: its title and its words, so it
/// comes back when they change.
pub fn key(notice: &HostNotice) -> String {
    format!("{}\n{}", notice.title, notice.message)
}

/// One notice row for the Mixer and the Strip screens: `notice` with its
/// action, "Hide" for a `hideable` warning, and "N more" while `others`
/// has any, which opens the list of every notice with its action.
pub fn compact_line(
    ui: &mut Ui,
    notice: &HostNotice,
    others: &[&HostNotice],
    hideable: bool,
) -> Option<Compact> {
    let mut done = None;
    line(
        ui,
        notice.title,
        token(notice.level),
        &notice.message,
        |actions| {
            if let Some(kind) = more(actions, others) {
                done = Some(Compact::Act(kind));
            }
            if hideable
                && notice.level == NoticeLevel::Warn
                && action(actions, "Hide", true, false)
                    .hint("Put this warning away until its words change")
                    .clicked()
            {
                done = Some(Compact::Hide(key(notice)));
            }
            if let Some(kind) = notice_actions(actions, notice) {
                done = Some(Compact::Act(kind));
            }
        },
    );
    done
}

/// The row of the Mixer and the Strip screens when the operator put every
/// notice away: "N hidden" at the right, which opens their list, each with
/// its action and Show. Returns what the operator clicks.
pub fn hidden_line(ui: &mut Ui, hidden: &[&HostNotice]) -> Option<Compact> {
    let rect = ui.max_rect().shrink2(egui::vec2(space::S24, 0.0));
    let mut actions = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    list(
        &mut actions,
        &format!("{} hidden", hidden.len()),
        hidden,
        true,
    )
}

/// "N more" while `others` has any, which opens the list of every other
/// notice with its action. Returns the action that the operator clicks.
pub fn more(actions: &mut Ui, others: &[&HostNotice]) -> Option<NoticeAction> {
    if others.is_empty() {
        return None;
    }
    match list(actions, &format!("{} more", others.len()), others, false) {
        Some(Compact::Act(kind)) => Some(kind),
        _ => None,
    }
}

/// An action `label` that opens the list of `others`, each with its
/// action, and with `show` each with Show. Returns what the operator
/// clicks.
fn list(actions: &mut Ui, label: &str, others: &[&HostNotice], show: bool) -> Option<Compact> {
    let mut done = None;
    let more = action(actions, label, true, false);
    // No wider than the window.
    let room = actions.ctx().content_rect().width() - space::S24 * 2.0;
    egui::Popup::menu(&more).show(|ui| {
        ui.set_max_width(room.min(420.0));
        egui::Grid::new("notice-list")
            .num_columns(2)
            .spacing(egui::vec2(space::S12, space::S6))
            .show(ui, |ui| {
                for (index, other) in others.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_max_width((room - 100.0).clamp(120.0, 320.0));
                        crate::theme::widgets::text(
                            ui,
                            other.title,
                            Role::Strong,
                            token(other.level),
                        );
                        ui.label(egui::RichText::new(&other.message).font(Role::Body.font()));
                    });
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(kind) = notice_actions(ui, other) {
                                done = Some(Compact::Act(kind));
                            }
                            if show && action(ui, "Show", true, false).clicked() {
                                done = Some(Compact::Show(key(other)));
                            }
                        });
                    });
                    ui.end_row();
                }
            });
    });
    done
}

/// The banner of a closed engine link: why it closed, and that the
/// controls are off. With `connect`, a Connect action at the right. Returns
/// true when the operator clicks it.
pub fn link_line(
    ui: &mut Ui,
    failure: Option<ConnectError>,
    connect: bool,
    others: &[&HostNotice],
) -> (bool, Option<NoticeAction>) {
    let message = match failure {
        Some(failure) => format!("{} Controls are off.", failure.text()),
        None => {
            "The link to the engine is closed. Controls are off until it opens again.".to_owned()
        }
    };
    let mut clicked = false;
    let mut other = None;
    line(ui, "Link lost", Token::Fault, &message, |actions| {
        other = more(actions, others);
        clicked = connect && action(actions, "Connect", true, false).clicked();
    });
    (clicked, other)
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        Aes67Receive, BusId, Channel, ChannelId, ClockSource, FxId, FxInstance, FxKind, IoChannel,
        ModelError, ObjectRef, ParamRef, SampleRate, Show, ShowId, StreamId, Width,
    };
    use lambda_protocol::{Limit, Reason, Rejected, Revision};
    use uuid::Uuid;

    use super::{NoticeText, model_error_text, name_list, reasons_line};
    use crate::mirror::{Notice, Rejection};

    /// A model error names objects as the operator knows them: a strip by
    /// its name, an FX by its kind and position, an AES67 stream by its
    /// session name, and an object that the show does not hold by its kind
    /// and a short ID, never a Debug ID.
    /// A note of the UI keeps its level wherever it shows, also in the
    /// list under a closed link: info, or a warning when it refused.
    #[test]
    fn a_note_keeps_its_level() {
        use crate::app::NoticeLevel;
        let note = |refused| Notice::Note {
            title: "Paste",
            line: String::new(),
            refused,
        };
        assert_eq!(super::level(&note(false)), NoticeLevel::Info);
        assert_eq!(super::level(&note(true)), NoticeLevel::Warn);
    }

    #[test]
    fn model_errors_name_objects_not_ids() {
        let mut show = Show::new(
            ShowId(Uuid::from_u128(1)),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let vox = ChannelId(Uuid::from_u128(2));
        let comp = FxId(Uuid::from_u128(3));
        let mut channel = Channel::new(vox, "Vox", Width::Mono);
        channel.inserts[1] = Some(comp);
        show.channels.push(channel);
        show.fx
            .push(FxInstance::new(comp, FxKind::Compressor, Width::Mono));
        let param = FxKind::Compressor.params()[0];
        let out_of_range = ModelError::OutOfRange {
            target: ParamRef::Fx(comp, param.id),
            value: 99.0,
        };
        assert_eq!(
            model_error_text(&out_of_range, Some(&show)),
            format!(
                "99 is out of range for {} of Compressor on Vox insert 2",
                param.name
            )
        );
        let missing = ModelError::NotFound(ObjectRef::Bus(BusId(Uuid::from_u128(0xabc_1234_5678))));
        assert_eq!(
            model_error_text(&missing, Some(&show)),
            "Bus 12345678 does not exist"
        );
        let stage = StreamId(Uuid::from_u128(4));
        show.aes67.receives.push(Aes67Receive {
            id: stage,
            session: "Stage box".into(),
            input: IoChannel(0),
        });
        let channels = ModelError::StreamChannels {
            stream: stage,
            channels: 12,
            max: 10,
        };
        assert_eq!(
            model_error_text(&channels, Some(&show)),
            "AES67 stream Stage box has 12 channels. At this rate and packet time, a packet holds 10"
        );
    }

    /// The banner keeps to one reason and two names; the details keep
    /// every reason and every name.
    #[test]
    fn the_line_shows_the_first_reason_and_counts_the_rest() {
        let mut show = Show::new(
            ShowId(Uuid::from_u128(1)),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        show.channels = (1..=12)
            .map(|n| {
                let id = ChannelId(Uuid::from_u128(n));
                Channel::new(id, format!("Ch {n}"), Width::Mono)
            })
            .collect();
        let objects = show
            .channels
            .iter()
            .map(|channel| ObjectRef::Channel(channel.id))
            .collect();
        let notice = Notice::Rejected(Rejection {
            rejected: Rejected {
                revision: Revision::default(),
                reasons: vec![
                    Reason {
                        limit: Limit::DspBudget,
                        needed: 450_000,
                        available: 400_000,
                        objects,
                    },
                    Reason {
                        limit: Limit::IoChannels,
                        needed: 70,
                        available: 64,
                        objects: Vec::new(),
                    },
                ],
            },
            edits: Vec::new(),
        });
        let text = NoticeText::of(&notice, Some(&show));
        assert_eq!(
            text.line,
            "DSP budget: needs 0.45 ms per block, the budget is 0.40 ms. \
             Change Ch 1, Ch 2 and 10 more"
        );
        // A host notice, such as a stored show that does not fit, uses the
        // same words on one line.
        let Notice::Rejected(rejection) = &notice else {
            unreachable!("the notice is a rejection")
        };
        assert_eq!(
            reasons_line(&rejection.rejected.reasons, Some(&show)),
            format!("{}. 1 more reason", text.line)
        );
        assert_eq!(text.details.len(), 2);
        assert_eq!(
            text.details[1],
            "I/O channels: needs 70, the backend has 64"
        );
        assert!(text.has_more());
    }

    /// Short lists read as a sentence; a list one longer than the cut
    /// names every object rather than "1 more".
    #[test]
    fn name_lists_read_as_sentences() {
        let names = |list: &[&str]| {
            list.iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(name_list(&names(&["Vox"]), 2), "Vox");
        assert_eq!(name_list(&names(&["Vox", "Bass"]), 2), "Vox and Bass");
        assert_eq!(
            name_list(&names(&["Vox", "Bass", "Keys"]), 2),
            "Vox, Bass and Keys"
        );
        assert_eq!(
            name_list(&names(&["Vox", "Bass", "Keys", "Kick"]), 2),
            "Vox, Bass and 2 more"
        );
    }
}
