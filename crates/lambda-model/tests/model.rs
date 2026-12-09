//! Show model tests: encoding, validation, edits, scenes and templates.

#![allow(clippy::float_cmp, reason = "the tests check exact stored values")]
#![allow(clippy::too_many_lines, reason = "table-driven tests list many cases")]

#[path = "support/deterministic.rs"]
mod deterministic;
#[path = "support/example.rs"]
mod example;

use std::num::NonZeroU8;

use lambda_model::cbor::{self, CborError};
use lambda_model::{
    Aes67, Bus, BusId, BusParam, BusPreset, BusProfile, BusSend, Change, Channel, ChannelId,
    ChannelParam, ClockSource, CueId, CueSource, Edit, FxId, FxInstance, FxKind, GroupSet,
    InsertSlot, IoChannel, Layer, LayerId, LayerItem, LayerSize, Layers, LoadError,
    MAX_LATENCY_RESERVE, MAX_LAYER_COLUMNS, MAX_LAYERS, MAX_MAIN_COLUMNS, MAX_PLUGIN_STATE_BYTES,
    MAX_TEXT_BYTES, MainColumn, MidiAction, ModelError, ObjectRef, OutputPatch, OutputSource,
    PacketTime, ParamGroup, ParamId, ParamKind, ParamRef, ParamSet, ParamValue, PluginParamId,
    PluginRef, Ramp, RecallScope, ReceiveDelay, STANDARD_TEMPLATE, SampleRate, SceneId, ScopeRule,
    SendParam, Setting, Show, ShowId, Solo, SourceSide, Starter, StreamId, StripRef, StripSet, Tap,
    TemplateFx, Width, load_show,
};
use uuid::Uuid;

use deterministic::assert_deterministic;
use example::*;

#[test]
fn example_show_is_valid_and_round_trips_byte_exact() {
    let show = example_show();
    show.validate().unwrap();
    let bytes = cbor::encode(&show);
    assert_deterministic(&bytes);
    let back = load_show(&bytes).unwrap();
    assert_eq!(back, show);
    assert_eq!(cbor::encode(&back), bytes);
}

#[test]
fn load_rejects_unknown_format_and_rate() {
    let mut bytes = cbor::encode(&example_show());
    // The document starts with map(18), key 0, then the format version 2.
    assert_eq!(bytes[..3], [0xb2, 0x00, 0x02]);
    bytes[2] = 0x03;
    assert_eq!(load_show(&bytes), Err(LoadError::Format(3)));

    let mut show = cbor::encode(&example_show());
    // Key 3, then the rate 96 000 as uint32 (0x1a 0x00017700). 44 100 is
    // 0x0000ac44.
    let at = show
        .windows(6)
        .position(|w| w == [0x03, 0x1a, 0x00, 0x01, 0x77, 0x00])
        .unwrap();
    show[at + 2..at + 6].copy_from_slice(&44_100u32.to_be_bytes());
    assert_eq!(
        load_show(&show),
        Err(LoadError::Cbor(CborError::UnknownValue))
    );
}

/// A show from before every strip had 8 insert positions holds lists of 4.
/// Such a channel and bus load with 8 positions: the 4 stored ones, then 4
/// empty. The old document is the example show with two lists cut to 4, so
/// its insert arrays have the old length.
#[test]
fn a_show_with_four_insert_positions_loads_with_eight() {
    let mut show = example_show();
    show.channels[0].inserts.swap(1, 3);
    let mut old = show.clone();
    old.channels[0].inserts.truncate(4);
    old.buses[2].inserts.truncate(4);
    let loaded = load_show(&cbor::encode(&old)).unwrap();
    let kick = &loaded.channels[0].inserts;
    assert_eq!(
        kick,
        &[Some(HPF), None, None, Some(COMP), None, None, None, None]
    );
    assert_eq!(loaded.buses[2].inserts.len(), 8);
    assert_eq!(loaded.buses[2].inserts[0], Some(REVERB));
    assert_eq!(loaded, show);
}

/// A show without AES67 streams has no key 15, and a show with no layers at
/// the default size has no key 16, so a document written before either
/// existed loads unchanged, with their defaults.
#[test]
fn shows_omit_default_aes67_and_layer_sections() {
    let mut show = example_show();
    show.layers = Layers::default();
    let bytes = cbor::encode(&show);
    // map(17): keys 0 to 15 and the scene data.
    assert_eq!(bytes[0], 0xb1);
    assert_eq!(load_show(&bytes), Ok(show.clone()));
    show.aes67 = Aes67::default();
    let bytes = cbor::encode(&show);
    // map(16): keys 0 to 14 and the scene data only.
    assert_eq!(bytes[0], 0xb0);
    assert_eq!(load_show(&bytes), Ok(show));
}

/// Layers change through edits. A removed strip leaves its column empty,
/// in place, so the other columns keep their places.
#[test]
fn layer_edits_and_strip_removal() {
    let mut show = example_show();
    let extra = Layer {
        id: LayerId(Uuid::from_u128(0x83)),
        columns: vec![None, Some(LayerItem::Channel(KEYS))],
    };
    show.apply(&[
        Edit::PutLayer(extra.clone()),
        Edit::MoveLayer {
            layer: extra.id,
            to: 0,
        },
        Edit::SetLayerSize(LayerSize::Eight),
        Edit::RemoveLayer(MONITORS),
        Edit::RemoveChannel(KICK),
    ])
    .unwrap();
    let ids: Vec<LayerId> = show.layers.layers.iter().map(|l| l.id).collect();
    assert_eq!(ids, [extra.id, FRONT]);
    assert_eq!(show.layers.size, LayerSize::Eight);
    assert_eq!(
        show.layers.layers[1].columns,
        [
            None,
            None,
            Some(LayerItem::Channel(VOX)),
            Some(LayerItem::Bus(MAIN))
        ]
    );
    assert_eq!(
        show.apply(&[Edit::RemoveLayer(MONITORS)]),
        Err(ModelError::NotFound(ObjectRef::Layer(MONITORS)))
    );
}

/// A removed strip leaves the main section, and a main section left with
/// no column is automatic again, so a show never holds an empty one.
#[test]
fn main_section_loses_removed_strips() {
    let mut show = example_show();
    show.apply(&[Edit::SetMainColumns(Some(vec![
        MainColumn::Channel(KICK),
        MainColumn::Mix,
    ]))])
    .unwrap();
    show.apply(&[Edit::RemoveChannel(KICK)]).unwrap();
    assert_eq!(show.layers.main, Some(vec![MainColumn::Mix]));
    show.apply(&[Edit::SetMainColumns(Some(vec![MainColumn::Channel(VOX)]))])
        .unwrap();
    show.apply(&[Edit::RemoveChannel(VOX)]).unwrap();
    assert_eq!(show.layers.main, None);
}

/// Each invalid set of layers fails validation with the error that names
/// its fault.
#[test]
fn layer_validation_names_each_fault() {
    let missing = ChannelId(Uuid::from_u128(0x99));
    let cases: [(&str, Mutation, ModelError); 7] = [
        (
            "a column with a missing strip",
            Box::new(move |s| s.layers.layers[0].columns[1] = Some(LayerItem::Channel(missing))),
            ModelError::Dangling {
                from: ObjectRef::Layer(FRONT),
                to: ObjectRef::Channel(missing),
            },
        ),
        (
            "more columns than the largest size",
            Box::new(|s| {
                s.layers.layers[0]
                    .columns
                    .resize(MAX_LAYER_COLUMNS + 1, None);
            }),
            ModelError::LayerColumns {
                layer: FRONT,
                columns: 17,
            },
        ),
        (
            "too many layers",
            Box::new(|s| {
                s.layers.layers = (0..=MAX_LAYERS as u128)
                    .map(|n| Layer {
                        id: LayerId(Uuid::from_u128(0x1000 + n)),
                        columns: Vec::new(),
                    })
                    .collect();
            }),
            ModelError::TooManyLayers(65),
        ),
        (
            "an empty main section",
            Box::new(|s| s.layers.main = Some(Vec::new())),
            ModelError::MainColumns,
        ),
        (
            "more main section columns than the most",
            Box::new(|s| {
                let main = vec![
                    MainColumn::Channel(KICK),
                    MainColumn::Channel(VOX),
                    MainColumn::Bus(MAIN),
                    MainColumn::Bus(MON),
                    MainColumn::Cue,
                ];
                assert_eq!(main.len(), MAX_MAIN_COLUMNS + 1);
                s.layers.main = Some(main);
            }),
            ModelError::MainColumns,
        ),
        (
            "a main section column twice",
            Box::new(|s| s.layers.main = Some(vec![MainColumn::Cue; 2])),
            ModelError::MainColumns,
        ),
        (
            "a main section column with a missing strip",
            Box::new(move |s| {
                s.layers.main = Some(vec![MainColumn::Channel(missing)]);
            }),
            ModelError::NotFound(ObjectRef::Channel(missing)),
        ),
    ];
    for (what, mutate, error) in cases {
        let mut show = example_show();
        mutate(&mut show);
        assert_eq!(show.validate(), Err(error), "{what}");
    }
}

/// A sent packet holds at most 1440 bytes of L24 and 64 channels.
#[test]
fn send_channel_limit_follows_rate_and_packet_time() {
    let cases = [
        (PacketTime::Ms1, SampleRate::Hz48000, 10),
        (PacketTime::Ms1, SampleRate::Hz96000, 5),
        (PacketTime::Us125, SampleRate::Hz48000, 64),
        (PacketTime::Us125, SampleRate::Hz96000, 40),
    ];
    for (time, rate, max) in cases {
        assert_eq!(time.max_channels(rate), max, "{time:?} at {rate:?}");
    }
}

/// AES67 streams change through edits. A rate change checks every send
/// against the limit at the new rate. A send can end at the last AES67
/// output.
#[test]
fn aes67_edits_and_rate_changes_keep_streams_valid() {
    let mut show = example_show();
    let mut mix = show.aes67.sends[0].clone();
    mix.channels = NonZeroU8::new(10).unwrap();
    let mut multitrack = show.aes67.sends[1].clone();
    multitrack.output = IoChannel(88);
    let puts = [Edit::PutSend(multitrack), Edit::PutSend(mix)];
    let too_many = ModelError::StreamChannels {
        stream: MIX,
        channels: 10,
        max: 5,
    };
    assert_eq!(show.apply(&puts), Err(too_many.clone()));
    let mut at_48k = vec![Edit::SetRate(SampleRate::Hz48000)];
    at_48k.extend(puts);
    show.apply(&at_48k).unwrap();
    assert_eq!(show.aes67.sends[0].channels.get(), 10);
    assert_eq!(show.aes67.sends[1].output, IoChannel(88));
    assert_eq!(
        show.apply(&[Edit::SetRate(SampleRate::Hz96000)]),
        Err(too_many)
    );

    let delay = ReceiveDelay::from_us(500).unwrap();
    show.apply(&[Edit::RemoveStream(STAGE), Edit::SetReceiveDelay(delay)])
        .unwrap();
    assert!(show.aes67.receives.is_empty());
    assert_eq!(show.aes67.delay, delay);
    assert_eq!(
        show.apply(&[Edit::RemoveStream(STAGE)]),
        Err(ModelError::NotFound(ObjectRef::Stream(STAGE)))
    );
}

/// A change that makes the example show invalid.
type Mutation = Box<dyn Fn(&mut Show)>;

/// Each invalid show fails validation with the error that names its fault.
#[test]
fn validation_names_each_fault() {
    let comp = FxKind::Compressor.params()[0];
    let mut cases: Vec<(&str, Mutation, ModelError)> = vec![
        (
            "duplicate ID",
            Box::new(|s| s.buses[1].id = BusId(KICK.0)),
            ModelError::DuplicateId(ObjectRef::Bus(BusId(KICK.0))),
        ),
        (
            "send to a missing bus",
            Box::new(|s| s.channels[0].sends[0].bus = BusId(Uuid::from_u128(0x99))),
            ModelError::Dangling {
                from: ObjectRef::Channel(KICK),
                to: ObjectRef::Bus(BusId(Uuid::from_u128(0x99))),
            },
        ),
        (
            "channel insert count",
            Box::new(|s| s.channels[0].inserts.push(None)),
            ModelError::InsertCount {
                strip: StripRef::Channel(KICK),
                count: 9,
            },
        ),
        (
            "bus insert count",
            Box::new(|s| s.buses[0].inserts.truncate(4)),
            ModelError::InsertCount {
                strip: StripRef::Bus(MAIN),
                count: 4,
            },
        ),
        (
            "FX width",
            Box::new(|s| s.fx[0].width = Width::Stereo),
            ModelError::WidthMismatch {
                fx: HPF,
                strip: StripRef::Channel(KICK),
            },
        ),
        (
            "FX in two positions",
            Box::new(|s| s.channels[0].inserts[3] = Some(EQ)),
            ModelError::FxPlacedTwice(EQ),
        ),
        (
            "FX in no position",
            Box::new(|s| s.channels[0].inserts[0] = None),
            ModelError::FxUnplaced(HPF),
        ),
        (
            "FX value above the catalogue range",
            Box::new(move |s| {
                s.fx[1].params.0.insert(comp.id, comp.max + 1.0);
            }),
            ModelError::OutOfRange {
                target: ParamRef::Fx(COMP, comp.id),
                value: comp.max + 1.0,
            },
        ),
        (
            "FX parameter not in the catalogue",
            Box::new(|s| {
                s.fx[1].params.0.insert(ParamId(999), 0.0);
            }),
            ModelError::NoSuchParam(ParamRef::Fx(COMP, ParamId(999))),
        ),
        (
            "trim range",
            Box::new(|s| s.channels[1].trim_db = 30.0),
            ModelError::OutOfRange {
                target: ParamRef::Channel(VOX, ChannelParam::Trim),
                value: 30.0,
            },
        ),
        (
            "alignment range",
            Box::new(|s| s.channels[1].align_ms = 340.5),
            ModelError::OutOfRange {
                target: ParamRef::Channel(VOX, ChannelParam::Align),
                value: 340.5,
            },
        ),
        (
            "right polarity of a mono channel",
            Box::new(|s| s.channels[0].invert[1] = true),
            ModelError::NoSuchParam(ParamRef::Channel(KICK, ChannelParam::InvertRight)),
        ),
        (
            "two sends to one bus",
            Box::new(|s| s.channels[2].sends.push(BusSend::new(MAIN, Tap::PreFader))),
            ModelError::DuplicateSend {
                from: StripRef::Channel(KEYS),
                to: MAIN,
            },
        ),
        (
            "bus sends to itself",
            Box::new(|s| s.buses[1].sends.push(BusSend::new(MON, Tap::PostFader))),
            ModelError::BusCycle(vec![MON]),
        ),
        (
            "channel side patched twice",
            Box::new(|s| s.patch.inputs.push(s.patch.inputs[0])),
            ModelError::DuplicateInputPatch {
                channel: KICK,
                side: SourceSide::A,
            },
        ),
        (
            "two sources on one output",
            Box::new(|s| {
                s.patch.outputs.push(OutputPatch {
                    source: OutputSource::Cue(CueId::A),
                    output: IoChannel(1),
                    group: None,
                });
            }),
            ModelError::OutputConflict(IoChannel(1)),
        ),
        (
            "stereo pair past the last channel",
            Box::new(|s| s.patch.inputs[3].input = IoChannel(u16::MAX)),
            ModelError::IoChannelRange(IoChannel(u16::MAX)),
        ),
        (
            "stream ID used by a channel",
            Box::new(|s| s.aes67.receives[0].id = StreamId(KICK.0)),
            ModelError::DuplicateId(ObjectRef::Stream(StreamId(KICK.0))),
        ),
        (
            "receive past the last AES67 input",
            Box::new(|s| s.aes67.receives[0].input = IoChannel(128)),
            ModelError::StreamRange(STAGE),
        ),
        (
            "two receives at one input",
            Box::new(|s| {
                let mut copy = s.aes67.receives[0].clone();
                copy.id = StreamId(Uuid::from_u128(0x74));
                s.aes67.receives.push(copy);
            }),
            ModelError::StreamOverlap {
                stream: StreamId(Uuid::from_u128(0x74)),
                other: STAGE,
            },
        ),
        (
            "receive with no session name",
            Box::new(|s| s.aes67.receives[0].session.clear()),
            ModelError::SessionName(STAGE),
        ),
        (
            "send past the last AES67 output",
            Box::new(|s| s.aes67.sends[1].output = IoChannel(89)),
            ModelError::StreamRange(MULTITRACK),
        ),
        (
            "two sends share an output",
            Box::new(|s| s.aes67.sends[1].output = IoChannel(4)),
            ModelError::StreamOverlap {
                stream: MULTITRACK,
                other: MIX,
            },
        ),
        (
            "send above the channel limit",
            Box::new(|s| s.aes67.sends[0].channels = NonZeroU8::new(6).unwrap()),
            ModelError::StreamChannels {
                stream: MIX,
                channels: 6,
                max: 5,
            },
        ),
        (
            "two sends with one session name",
            Box::new(|s| s.aes67.sends[1].session = "Lambda mix".into()),
            ModelError::SessionName(MULTITRACK),
        ),
        (
            "two sends on one group",
            Box::new(|s| s.aes67.sends[1].group = s.aes67.sends[0].group),
            ModelError::DuplicateGroup(MULTITRACK),
        ),
        (
            "cue source is a missing bus",
            Box::new(|s| s.cue.idle = CueSource::Bus(BusId(Uuid::from_u128(0x98)))),
            ModelError::NotFound(ObjectRef::Bus(BusId(Uuid::from_u128(0x98)))),
        ),
        (
            "template parameter not in the catalogue",
            Box::new(|s| {
                let fx = s.templates[0].inserts[0].as_mut().unwrap();
                fx.params.0.insert(ParamId(999), 0.0);
            }),
            ModelError::TemplateParam {
                template: VOCAL,
                position: 0,
                param: 999,
            },
        ),
        (
            "template too long",
            Box::new(|s| s.templates[0].inserts.resize(9, None)),
            ModelError::TemplateTooLong {
                template: VOCAL,
                positions: 9,
            },
        ),
        (
            "two scenes with one number",
            Box::new(|s| {
                let mut copy = s.scenes[0].clone();
                copy.id = SceneId(Uuid::from_u128(0x42));
                s.scenes.push(copy);
            }),
            ModelError::DuplicateSceneNumber {
                scene: SceneId(Uuid::from_u128(0x42)),
                number: 1,
            },
        ),
        (
            "scene stores a parameter twice",
            Box::new(|s| {
                change_body(s, 0, |body| {
                    body.values.push(Setting {
                        target: ParamRef::Channel(VOX, ChannelParam::Mute),
                        value: ParamValue::Switch(true),
                    });
                });
            }),
            ModelError::DuplicateSetting {
                scene: VERSE,
                target: ParamRef::Channel(VOX, ChannelParam::Mute),
            },
        ),
        (
            "scene stores a solo",
            Box::new(|s| {
                change_body(s, 0, |body| {
                    body.values.push(Setting {
                        target: ParamRef::Solo(StripRef::Channel(KICK)),
                        value: ParamValue::Solo(Solo::Off),
                    });
                });
            }),
            ModelError::NotSceneParam {
                scene: VERSE,
                target: ParamRef::Solo(StripRef::Channel(KICK)),
            },
        ),
        (
            "scene scope names a missing strip",
            Box::new(|s| {
                s.scenes[0].scope = RecallScope(vec![ScopeRule {
                    strips: StripSet::Only(vec![StripRef::Channel(ChannelId(Uuid::from_u128(
                        0x97,
                    )))]),
                    groups: GroupSet::ALL,
                }]);
            }),
            ModelError::Dangling {
                from: ObjectRef::Scene(VERSE),
                to: ObjectRef::Channel(ChannelId(Uuid::from_u128(0x97))),
            },
        ),
        (
            "MIDI sets a switch",
            Box::new(|s| {
                s.midi.0[0].action = MidiAction::SetParam {
                    target: ParamRef::Channel(VOX, ChannelParam::Mute),
                    min: 0.0,
                    max: 1.0,
                };
            }),
            ModelError::MidiTarget(ParamRef::Channel(VOX, ChannelParam::Mute)),
        ),
        (
            "MIDI recalls a missing scene",
            Box::new(|s| {
                s.midi.0[2].action = MidiAction::RecallScene(SceneId(Uuid::from_u128(0x96)));
            }),
            ModelError::NotFound(ObjectRef::Scene(SceneId(Uuid::from_u128(0x96)))),
        ),
    ];
    cases.extend::<[(&str, Mutation, ModelError); 7]>([
        (
            "plug-in data on a catalogue kind",
            Box::new(|s| s.fx[0].plugin = s.fx[4].plugin.clone()),
            ModelError::PluginData(HPF),
        ),
        (
            "plug-in without plug-in data",
            Box::new(|s| s.fx[4].plugin = None),
            ModelError::PluginData(PLUGIN),
        ),
        (
            "plug-in without a class ID",
            Box::new(|s| s.fx[4].plugin.as_mut().unwrap().plugin.class_id.clear()),
            ModelError::PluginReference(PLUGIN),
        ),
        (
            "plug-in state too large",
            Box::new(|s| {
                s.fx[4].plugin.as_mut().unwrap().state = vec![0; MAX_PLUGIN_STATE_BYTES + 1].into();
            }),
            ModelError::PluginStateSize {
                fx: PLUGIN,
                bytes: u32::try_from(MAX_PLUGIN_STATE_BYTES + 1).unwrap(),
            },
        ),
        (
            "latency reserve too large",
            Box::new(|s| s.fx[4].plugin.as_mut().unwrap().reserve = MAX_LATENCY_RESERVE + 1),
            ModelError::LatencyReserve {
                fx: PLUGIN,
                frames: MAX_LATENCY_RESERVE + 1,
            },
        ),
        (
            "plug-in value above 1",
            Box::new(|s| {
                let values = &mut s.fx[4].plugin.as_mut().unwrap().values.0;
                values.insert(PluginParamId(7), 1.5);
            }),
            ModelError::OutOfRange {
                target: ParamRef::Plugin(PLUGIN, PluginParamId(7)),
                value: 1.5,
            },
        ),
        (
            "template holds a plug-in",
            Box::new(|s| {
                s.templates[0].inserts[1] = Some(TemplateFx {
                    kind: FxKind::Plugin,
                    params: lambda_model::ParamValues::default(),
                    bypass: false,
                    disabled: false,
                    uncompensated: false,
                });
            }),
            ModelError::TemplatePlugin {
                template: VOCAL,
                position: 1,
            },
        ),
    ]);
    // A toggle or choice takes whole numbers only, if the catalogue has one.
    let whole = FxKind::ALL.into_iter().find_map(|kind| {
        let desc = kind
            .params()
            .iter()
            .find(|desc| !matches!(desc.kind, ParamKind::Continuous))?;
        Some((kind, *desc))
    });
    if let Some((kind, desc)) = whole {
        cases.push((
            "FX choice is not a whole number",
            Box::new(move |s| {
                let mut fx = FxInstance::new(FxId(Uuid::from_u128(0x35)), kind, Width::Mono);
                fx.params.0.insert(desc.id, desc.min + 0.5);
                s.channels[0].inserts[2] = Some(fx.id);
                s.fx.push(fx);
            }),
            ModelError::OutOfRange {
                target: ParamRef::Fx(FxId(Uuid::from_u128(0x35)), desc.id),
                value: desc.min + 0.5,
            },
        ));
    }
    for (name, mutate, expected) in cases {
        let mut show = example_show();
        mutate(&mut show);
        let checked = show.check_scene_data().and_then(|()| show.validate());
        assert_eq!(checked, Err(expected), "{name}");
    }
}

#[test]
fn bus_cycles_are_found_and_fan_in_is_not_a_cycle() {
    let mut show = example_show();
    // MON -> VERB -> MAIN is a chain; MAIN -> MON closes a cycle.
    show.buses[1].sends.push(BusSend::new(VERB, Tap::PostFader));
    show.validate().unwrap();
    show.buses[0].sends.push(BusSend::new(MON, Tap::PostFader));
    assert_eq!(
        show.validate(),
        Err(ModelError::BusCycle(vec![MAIN, MON, VERB]))
    );
}

/// The profile counts mono connections: a stereo source counts 2.
#[test]
fn bus_fan_in_counts_stereo_sources_twice() {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Fan-in",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    show.buses.push(Bus::new(
        MAIN,
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In32,
    ));
    for n in 0..16 {
        let mut ch = Channel::new(ChannelId(Uuid::from_u128(0x100 + n)), "St", Width::Stereo);
        ch.sends.push(BusSend::new(MAIN, Tap::PostFader));
        show.channels.push(ch);
    }
    assert_eq!(show.bus_inputs(MAIN), 32);
    show.validate().unwrap();

    let mut mono = Channel::new(ChannelId(Uuid::from_u128(0x200)), "M", Width::Mono);
    mono.sends.push(BusSend::new(MAIN, Tap::PostFader));
    let edit = Edit::AddChannel {
        channel: mono,
        at: 0,
    };
    assert_eq!(
        show.apply(std::slice::from_ref(&edit)),
        Err(ModelError::BusFanIn {
            bus: MAIN,
            needed: 33,
            available: 32,
        })
    );
    show.apply(&[
        Edit::SetBusProfile {
            bus: MAIN,
            profile: BusProfile::In64,
        },
        edit,
    ])
    .unwrap();
}

/// A failed transaction or parameter set leaves the show unchanged.
#[test]
fn failed_edits_leave_the_show_unchanged() {
    let original = example_show();
    let new_fx = FxInstance::new(FxId(Uuid::from_u128(0x36)), FxKind::Gate, Width::Mono);
    let cases = [
        (
            Edit::CreateFx {
                fx: new_fx.clone(),
                slot: InsertSlot {
                    strip: StripRef::Channel(KICK),
                    index: 0,
                },
            },
            ModelError::SlotOccupied(InsertSlot {
                strip: StripRef::Channel(KICK),
                index: 0,
            }),
        ),
        (
            Edit::CreateFx {
                fx: new_fx,
                slot: InsertSlot {
                    strip: StripRef::Channel(KICK),
                    index: 8,
                },
            },
            ModelError::NoSuchSlot(InsertSlot {
                strip: StripRef::Channel(KICK),
                index: 8,
            }),
        ),
        (
            Edit::MoveChannel {
                channel: KICK,
                to: 3,
            },
            ModelError::Position { index: 3, len: 2 },
        ),
        (
            Edit::MoveFx {
                fx: EQ,
                slot: InsertSlot {
                    strip: StripRef::Bus(VERB),
                    index: 1,
                },
            },
            ModelError::WidthMismatch {
                fx: EQ,
                strip: StripRef::Bus(VERB),
            },
        ),
    ];
    for (edit, expected) in cases {
        let mut show = original.clone();
        // A valid edit first: it must not survive the failure.
        let rename = Edit::RenameShow("Changed".into());
        assert_eq!(show.apply(&[rename, edit]), Err(expected));
        assert_eq!(show, original);
    }

    let mut show = original.clone();
    let fader = ParamRef::Channel(VOX, ChannelParam::Fader);
    let mute = ParamRef::Channel(VOX, ChannelParam::Mute);
    let set = |target, value, ramp| ParamSet {
        target,
        value,
        ramp,
    };
    let ramp = Ramp::from_ms(100);
    for (bad, expected) in [
        (
            set(mute, ParamValue::Switch(true), ramp),
            ModelError::RampNotAllowed(mute),
        ),
        (
            set(mute, ParamValue::Number(1.0), None),
            ModelError::WrongValueKind(mute),
        ),
        (
            set(fader, ParamValue::Number(11.0), None),
            ModelError::OutOfRange {
                target: fader,
                value: 11.0,
            },
        ),
        (
            set(
                ParamRef::Send {
                    from: StripRef::Channel(KEYS),
                    to: MON,
                    param: SendParam::Level,
                },
                ParamValue::Number(0.0),
                None,
            ),
            ModelError::NoSuchSend {
                from: StripRef::Channel(KEYS),
                to: MON,
            },
        ),
    ] {
        let good = set(fader, ParamValue::Number(-10.0), ramp);
        assert_eq!(show.apply_sets(&[good, bad]), Err(expected));
        assert_eq!(show, original);
    }
}

/// Two copies that apply the same broadcast changes stay equal, byte for
/// byte, and a rejected change leaves both as they were.
#[test]
fn applying_changes_is_deterministic() {
    let new_bus = BusId(Uuid::from_u128(0x24));
    let changes = [
        Change::Edits(vec![
            Edit::AddBus {
                bus: Bus::new(new_bus, BusPreset::Group, Width::Stereo, BusProfile::In32),
                at: 1,
            },
            Edit::AddSend {
                from: StripRef::Channel(KEYS),
                send: BusSend::new(new_bus, Tap::PostFader),
            },
            Edit::AddSend {
                from: StripRef::Bus(new_bus),
                send: BusSend::new(MAIN, Tap::PostFader),
            },
            Edit::MoveFx {
                fx: COMP,
                slot: InsertSlot {
                    strip: StripRef::Channel(VOX),
                    index: 7,
                },
            },
            Edit::PatchOutput(OutputPatch {
                source: OutputSource::Bus(new_bus),
                output: IoChannel(1),
                group: None,
            }),
        ]),
        Change::Sets(vec![
            ParamSet {
                target: ParamRef::Bus(new_bus, BusParam::Fader),
                value: ParamValue::Number(-3.0),
                ramp: Ramp::from_ms(50),
            },
            ParamSet {
                target: ParamRef::FxBypass(COMP),
                value: ParamValue::Switch(true),
                ramp: None,
            },
        ]),
        // Rejected: the send would close a cycle.
        Change::Edits(vec![Edit::AddSend {
            from: StripRef::Bus(MAIN),
            send: BusSend::new(new_bus, Tap::PostFader),
        }]),
        Change::Edits(vec![Edit::RemoveChannel(KICK), Edit::RemoveBus(MON)]),
    ];
    let mut engine = example_show();
    let mut client = example_show();
    for change in &changes {
        let wire: Change = cbor::decode(&cbor::encode(change)).unwrap();
        let before = engine.clone();
        let result = engine.apply_change(change);
        assert_eq!(client.apply_change(&wire), result);
        if result.is_err() {
            assert_eq!(engine, before);
        }
        assert_eq!(cbor::encode(&engine), cbor::encode(&client));
    }
    // The new stereo bus on outputs 1 and 2 replaced MAIN (0 and 1) and
    // MON (2).
    assert_eq!(
        engine.patch.outputs,
        [
            OutputPatch {
                source: OutputSource::Cue(CueId::A),
                output: IoChannel(4),
                group: None,
            },
            OutputPatch {
                source: OutputSource::Bus(new_bus),
                output: IoChannel(1),
                group: None,
            },
        ]
    );
}

/// Removing an object removes every reference to it, so the show stays
/// valid.
/// Plug-in values are normalized and may use any VST3 ID; the plug-in
/// edits apply only to plug-ins; removal purges plug-in values from scenes.
#[test]
fn plugin_values_and_edits_follow_the_model_rules() {
    let mut show = example_show();
    let new_id = ParamRef::Plugin(PLUGIN, PluginParamId(0xDEAD_BEEF));
    show.apply_sets(&[ParamSet {
        target: new_id,
        value: ParamValue::Number(0.25),
        ramp: None,
    }])
    .unwrap();
    assert_eq!(show.param(&new_id).unwrap().0, ParamValue::Number(0.25));
    assert!(show.strip_params(StripRef::Channel(KEYS)).contains(&new_id));
    let refused = show.check_set(&ParamSet {
        target: ParamRef::Plugin(HPF, PluginParamId(1)),
        value: ParamValue::Number(0.5),
        ramp: None,
    });
    assert_eq!(
        refused,
        Err(ModelError::NoSuchParam(ParamRef::Plugin(
            HPF,
            PluginParamId(1)
        )))
    );

    show.apply(&[
        Edit::SetPluginState {
            fx: PLUGIN,
            state: vec![9; 3].into(),
        },
        Edit::SetLatencyReserve {
            fx: PLUGIN,
            frames: 128,
        },
    ])
    .unwrap();
    let plugin = show.fx(PLUGIN).unwrap().plugin.as_deref().unwrap();
    assert_eq!(
        (&plugin.state, plugin.reserve),
        (&vec![9_u8; 3].into(), 128)
    );
    assert_eq!(
        show.apply(&[Edit::SetLatencyReserve { fx: HPF, frames: 1 }]),
        Err(ModelError::PluginData(HPF))
    );

    let scene = show.scenes[0].clone();
    let body = show.scene_content(&scene).unwrap();
    let plugin_value = ParamRef::Plugin(PLUGIN, PluginParamId(7));
    assert!(
        body.values
            .iter()
            .any(|setting| setting.target == plugin_value)
    );
    show.apply(&[Edit::RemoveFx(PLUGIN)]).unwrap();
    // The body keeps the value; a recall skips it, as its object went.
    assert_eq!(show.scenes[0].body, scene.body);
    assert!(recalled_targets(&show).all(|target| !matches!(target, ParamRef::Plugin(..))));
    let instance = FxInstance::plugin(FxId::generate(), Width::Mono, PluginRef::default());
    assert!(!instance.plugin.as_ref().unwrap().plugin.is_valid());
}

/// The targets that a recall of the first scene sets, with no recall
/// safes.
fn recalled_targets(show: &Show) -> impl Iterator<Item = ParamRef> {
    let mut show = show.clone();
    show.safes = RecallScope::default();
    let mut scene = show.scenes[0].clone();
    scene.scope = RecallScope::whole();
    let mut body = show.scene_content(&scene).unwrap();
    // Every stored value differs from the show's, so a recall plans each
    // one that it can set.
    for setting in &mut body.values {
        setting.value = match setting.value {
            ParamValue::Number(value) => ParamValue::Number(value + 0.25),
            ParamValue::Switch(on) => ParamValue::Switch(!on),
            other => other,
        };
    }
    let plan = show.plan_recall(&scene, &body);
    (plan.start.into_iter().chain(plan.end)).map(|set| set.target)
}

#[test]
fn removal_purges_references() {
    let mut show = example_show();
    show.apply(&[Edit::RemoveChannel(KICK), Edit::RemoveBus(VERB)])
        .unwrap();
    assert!(
        show.fx
            .iter()
            .all(|fx| ![HPF, COMP, REVERB].contains(&fx.id))
    );
    assert!(show.channels[0].sends.iter().all(|s| s.bus != VERB));
    assert!(show.patch.inputs.iter().all(|p| p.channel != KICK));
    assert!(
        show.patch
            .outputs
            .iter()
            .all(|p| !matches!(p.source, OutputSource::Direct { channel: KICK, .. }))
    );
    assert!(recalled_targets(&show).all(|target| {
        !matches!(
            show.owner(&target),
            Some(StripRef::Channel(KICK) | StripRef::Bus(VERB)) | None
        )
    }));
    assert_eq!(
        show.safes,
        RecallScope(vec![ScopeRule {
            strips: StripSet::Only(vec![]),
            groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
        }])
    );
    // The mute toggle of KICK is gone; the fader and scene bindings stay.
    assert_eq!(show.midi.0.len(), 2);

    show.apply(&[Edit::RemoveScene(VERSE)]).unwrap();
    assert_eq!(show.midi.0.len(), 1);
    show.apply(&[Edit::RemoveBus(MAIN)]).unwrap();
    assert_eq!(show.cue.idle, CueSource::Silent);
}

#[test]
fn capture_respects_scope_and_never_stores_solo() {
    let show = example_show();
    let scope = RecallScope(vec![
        ScopeRule {
            strips: StripSet::Only(vec![StripRef::Channel(VOX)]),
            groups: GroupSet::EMPTY.with(ParamGroup::Sends),
        },
        ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::EMPTY.with(ParamGroup::Pan),
        },
    ]);
    let values = show.capture(&scope);
    let targets: Vec<ParamRef> = values.iter().map(|s| s.target).collect();
    let vox_send = |to, param| ParamRef::Send {
        from: StripRef::Channel(VOX),
        to,
        param,
    };
    let mut expected = vec![
        ParamRef::Channel(KICK, ChannelParam::Pan),
        ParamRef::Channel(VOX, ChannelParam::Pan),
    ];
    for to in [MAIN, VERB] {
        expected.extend(
            [
                SendParam::Level,
                SendParam::Pan,
                SendParam::Tap,
                SendParam::On,
            ]
            .map(|p| vox_send(to, p)),
        );
    }
    expected.extend([
        ParamRef::Channel(KEYS, ChannelParam::Pan),
        ParamRef::Bus(MAIN, BusParam::Pan),
        ParamRef::Bus(MON, BusParam::Pan),
        ParamRef::Bus(VERB, BusParam::Pan),
    ]);
    assert_eq!(targets, expected);
    assert_eq!(values[1].value, ParamValue::Number(-30.0));

    let everything = show.capture(&RecallScope::everything());
    assert!(
        everything
            .iter()
            .all(|s| !matches!(s.target, ParamRef::Solo(_) | ParamRef::CueLevel))
    );
    assert!(everything.contains(&Setting {
        target: ParamRef::FxBypass(REVERB),
        value: ParamValue::Switch(false),
    }));
}

#[test]
fn recall_plan_respects_scope_safes_and_fade_timing() {
    let mut show = example_show();
    let scene = show.scenes[0].clone();
    let body = show.scene_content(&scene).unwrap();
    let kick_fader = ParamRef::Channel(KICK, ChannelParam::Fader);
    let vox = |param| ParamRef::Channel(VOX, param);
    let vox_verb_on = ParamRef::Send {
        from: StripRef::Channel(VOX),
        to: VERB,
        param: SendParam::On,
    };
    let number = |target, value| ParamSet {
        target,
        value: ParamValue::Number(value),
        ramp: None,
    };
    let switch = |target, value| ParamSet {
        target,
        value: ParamValue::Switch(value),
        ramp: None,
    };
    // Change values after the capture. The recall brings them back.
    show.apply_sets(&[
        number(kick_fader, -20.0),
        number(vox(ChannelParam::Fader), -20.0),
        switch(vox(ChannelParam::Mute), true),
        switch(vox_verb_on, false),
        ParamSet {
            target: vox(ChannelParam::Source),
            value: ParamValue::Source(SourceSide::B),
            ramp: None,
        },
    ])
    .unwrap();
    // KICK's fader and mute are recall safe, so these changes stay.
    show.apply_sets(&[switch(ParamRef::Channel(KICK, ChannelParam::Mute), true)])
        .unwrap();

    let plan = show.plan_recall(&scene, &body);
    let ramp = Ramp::from_ms(1500);
    assert_eq!(plan.ramp, ramp.unwrap());
    // Continuous values ramp from the start. Vox's fader ramps up, so its
    // unmute opens at the start: a fade-in, not silence and then a jump.
    // A path that opens with no level ramp (the send) and the other
    // discrete values (the source) change at the end.
    assert_eq!(
        plan.start,
        [
            switch(vox(ChannelParam::Mute), false),
            ParamSet {
                target: vox(ChannelParam::Fader),
                value: ParamValue::Number(0.0),
                ramp,
            },
        ]
    );
    assert_eq!(
        plan.end,
        [
            ParamSet {
                target: vox(ChannelParam::Source),
                value: ParamValue::Source(SourceSide::A),
                ramp: None,
            },
            switch(vox_verb_on, true)
        ]
    );

    // A mute that turns on changes at the start; a narrower scope leaves
    // other groups alone.
    let mut quiet = scene.clone();
    quiet.scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);
    show.apply_sets(&[switch(vox(ChannelParam::Mute), false)])
        .unwrap();
    let mut quiet_body = body.clone();
    for setting in &mut quiet_body.values {
        if setting.target == vox(ChannelParam::Mute) {
            setting.value = ParamValue::Switch(true);
        }
    }
    let plan = show.plan_recall(&quiet, &quiet_body);
    assert_eq!(
        plan.start,
        [
            switch(vox(ChannelParam::Mute), true),
            ParamSet {
                target: vox(ChannelParam::Fader),
                value: ParamValue::Number(0.0),
                ramp,
            },
        ]
    );
    assert!(plan.end.is_empty());

    // A fade-out: the fader ramps down, so the mute closes at the end.
    for setting in &mut quiet_body.values {
        if setting.target == vox(ChannelParam::Fader) {
            setting.value = ParamValue::Number(-40.0);
        }
    }
    let plan = show.plan_recall(&quiet, &quiet_body);
    assert_eq!(
        plan.start,
        [ParamSet {
            target: vox(ChannelParam::Fader),
            value: ParamValue::Number(-40.0),
            ramp,
        }]
    );
    assert_eq!(plan.end, [switch(vox(ChannelParam::Mute), true)]);
}

/// Templates saved before the bypass key load as not bypassed, and a
/// template that bypasses nothing still encodes without the key.
#[test]
fn template_fx_without_bypass_key_is_not_bypassed() {
    // {0: 6 (gate), 1: {}}
    let old = [0xa2, 0x00, 0x06, 0x01, 0xa0];
    let fx: TemplateFx = cbor::decode(&old).unwrap();
    assert_eq!(fx.kind, FxKind::Gate);
    assert!(!fx.bypass);
    assert_eq!(cbor::encode(&fx), old);
}

#[test]
fn template_fills_inserts_on_creation() {
    let mut show = example_show();
    let template = show.templates[0].clone();
    let mut next = 0x60;
    let mut new_id = || {
        next += 1;
        FxId(Uuid::from_u128(next))
    };
    let lead = ChannelId(Uuid::from_u128(0x14));
    let edits = template
        .edits(Channel::new(lead, "Lead", Width::Mono), 3, &mut new_id)
        .unwrap();
    show.apply(&edits).unwrap();
    let ch = show.channel(lead).unwrap();
    let ids = [FxId(Uuid::from_u128(0x61)), FxId(Uuid::from_u128(0x62))];
    assert_eq!(
        ch.inserts,
        [
            Some(ids[0]),
            None,
            Some(ids[1]),
            None,
            None,
            None,
            None,
            None
        ]
    );
    assert_eq!(show.fx(ids[1]).unwrap().kind, FxKind::Compressor);
    // The example template bypasses its compressor position only.
    assert!(!show.fx(ids[0]).unwrap().bypass);
    assert!(show.fx(ids[1]).unwrap().bypass);

    let mut long = template;
    long.inserts.resize(8, None);
    long.inserts.push(Some(TemplateFx {
        kind: FxKind::Gate,
        params: lambda_model::ParamValues::default(),
        bypass: false,
        disabled: false,
        uncompensated: false,
    }));
    assert_eq!(
        long.edits(Channel::new(lead, "Lead", Width::Mono), 0, &mut new_id),
        Err(ModelError::TemplateTooLong {
            template: VOCAL,
            positions: 9,
        })
    );
}

/// Every starter gives a valid show for any backend, and patches only I/O
/// channels that the backend has.
#[test]
fn every_starter_validates_for_any_io_counts() {
    for starter in Starter::ALL {
        for (inputs, outputs) in [(0, 0), (2, 2), (8, 8), (64, 64)] {
            let mut show = Show::new(
                ShowId::generate(),
                "New",
                SampleRate::Hz48000,
                ClockSource::Tunnel,
            );
            let edits = starter.edits(inputs, outputs).unwrap();
            show.apply(&edits)
                .unwrap_or_else(|error| panic!("{starter:?} at {inputs}x{outputs}: {error}"));
            assert_eq!(show.templates.len(), 1);
            assert_eq!(show.templates[0].name, STANDARD_TEMPLATE);
            assert!(show.layers.layers.is_empty());
            assert!(show.patch.inputs.iter().all(|p| p.input.0 < inputs));
            for patch in &show.patch.outputs {
                assert!(patch.output.0 + show_output_width(&show, patch.source) <= outputs);
            }
            let channels = match starter {
                Starter::Empty | Starter::MainOnly => 0,
                Starter::FrontOfHouse | Starter::Monitors if inputs == 0 => 8,
                Starter::FrontOfHouse | Starter::Monitors => inputs.min(16),
            };
            assert_eq!(show.channels.len(), usize::from(channels), "{starter:?}");
        }
    }
}

fn show_output_width(show: &Show, source: OutputSource) -> u16 {
    match source {
        OutputSource::Bus(id) => lambda_model::format_channels(show.bus(id).unwrap().format),
        OutputSource::Cue(_) => 2,
        OutputSource::Tie(_) => 1,
        OutputSource::Direct { channel, .. } => {
            lambda_model::channel_count(show.channel(channel).unwrap().width)
        }
    }
}

/// The Standard template keeps audio flat: only the EQ is in, and every
/// value is the catalogue default, so the EQ gains are 0 dB.
#[test]
fn standard_template_is_flat() {
    let mut show = Show::new(
        ShowId::generate(),
        "New",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    show.apply(&Starter::FrontOfHouse.edits(2, 2).unwrap())
        .unwrap();
    let channel = &show.channels[0];
    let fx: Vec<&FxInstance> = channel
        .inserts
        .iter()
        .flatten()
        .map(|id| show.fx(*id).unwrap())
        .collect();
    let kinds: Vec<(FxKind, bool)> = fx.iter().map(|fx| (fx.kind, fx.bypass)).collect();
    assert_eq!(
        kinds,
        [
            (FxKind::HpLp, true),
            (FxKind::Gate, true),
            (FxKind::Eq4, false),
            (FxKind::Compressor, true),
        ]
    );
    let eq = fx[2];
    for desc in eq
        .kind
        .params()
        .iter()
        .filter(|d| d.key.ends_with("gain_db"))
    {
        assert_eq!(eq.params.value(desc), 0.0, "{}", desc.key);
    }
}

/// Spec: `MoveFx` onto a position that holds an FX swaps the two, on one
/// strip and between strips of the same width, so a strip with no free
/// position can still change its order. The show stays valid.
#[test]
fn a_move_onto_an_fx_swaps_the_two() {
    let mut show = example_show();
    let slot = |strip, index| InsertSlot {
        strip: StripRef::Channel(strip),
        index,
    };
    show.apply(&[Edit::MoveFx {
        fx: HPF,
        slot: slot(KICK, 1),
    }])
    .unwrap();
    assert_eq!(
        show.channel(KICK).unwrap().inserts[..2],
        [Some(COMP), Some(HPF)]
    );
    // Kick and Vox are mono: the compressor and the EQ change strips.
    show.apply(&[Edit::MoveFx {
        fx: COMP,
        slot: slot(VOX, 2),
    }])
    .unwrap();
    assert_eq!(show.channel(KICK).unwrap().inserts[0], Some(EQ));
    assert_eq!(show.channel(VOX).unwrap().inserts[2], Some(COMP));
    // A move to its own position changes nothing.
    let before = show.clone();
    show.apply(&[Edit::MoveFx {
        fx: COMP,
        slot: slot(VOX, 2),
    }])
    .unwrap();
    assert_eq!(show, before);
    show.validate().unwrap();
}

/// Architecture section 6, "Plug-in states by reference": a show document
/// holds a state's bytes, as every document before states by reference
/// did, so it loads unchanged; the wire form holds the hash and size; the
/// two forms are the same show. The states of a show have a limit
/// together, each counted for each instance that holds it.
#[test]
fn plugin_states_have_a_document_form_and_a_wire_form() {
    use lambda_model::{MAX_SHOW_STATE_BYTES, PluginState, StateRef};

    let document = example_show();
    let bytes = cbor::encode(&document);
    let state = |show: &Show| show.fx(PLUGIN).unwrap().plugin.clone().unwrap().state;
    // The document form is a bstr at plugin-fx key 1.
    let blob = [0x01, 0x44, 1, 2, 3, 4];
    assert!(bytes.windows(blob.len()).any(|window| window == blob));
    let loaded = load_show(&bytes).unwrap();
    assert_eq!(
        state(&loaded).bytes().map(AsRef::as_ref),
        Some(&[1, 2, 3, 4][..])
    );

    let mut wire = loaded.clone();
    for state in wire.states_mut() {
        state.detach();
    }
    assert_eq!(wire, loaded, "the same show in both forms");
    let encoded = cbor::encode(&wire);
    assert!(!encoded.windows(blob.len()).any(|window| window == blob));
    let decoded: Show = cbor::decode(&encoded).unwrap();
    assert_eq!(state(&decoded).bytes(), None);
    assert_eq!(
        state(&decoded).reference(),
        Some(StateRef::of(&[1, 2, 3, 4]))
    );
    assert_deterministic(&encoded);

    // Each instance counts, also with the same state: the show document
    // holds the bytes once for each instance, so it stays under its limit.
    let size = u32::try_from(MAX_PLUGIN_STATE_BYTES).unwrap();
    let rack = |hashes: &[u8]| {
        let mut show = Show::new(
            ShowId::generate(),
            "States",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let mut channel = Channel::new(ChannelId::generate(), "Keys", Width::Mono);
        for (slot, n) in channel.inserts.iter_mut().zip(hashes) {
            let mut fx = FxInstance::plugin(
                FxId::generate(),
                Width::Mono,
                PluginRef {
                    class_id: "565354416D7031746F6E650000000000".into(),
                    name: "Sampler".into(),
                    ..PluginRef::default()
                },
            );
            fx.plugin.as_mut().unwrap().state = PluginState::named(StateRef {
                hash: lambda_model::StateHash([*n; 32]),
                size,
            });
            *slot = Some(fx.id);
            show.fx.push(fx);
        }
        show.channels.push(channel);
        show
    };
    assert_eq!(
        rack(&[7; 7]).validate(),
        Ok(()),
        "one state, seven plug-ins"
    );
    let total = 8 * u64::from(size);
    assert!(total > MAX_SHOW_STATE_BYTES);
    for hashes in [[7; 8], [0, 1, 2, 3, 4, 5, 6, 7]] {
        assert_eq!(
            rack(&hashes).validate(),
            Err(ModelError::ShowStateSize(total))
        );
    }
}

/// Architecture section 6, "Limits": every free text of a show is bounded,
/// so a long name cannot make the show too large for one message.
#[test]
fn a_text_over_its_limit_is_refused() {
    let mut show = Show::new(
        ShowId::generate(),
        "x".repeat(MAX_TEXT_BYTES),
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    assert_eq!(show.validate(), Ok(()));
    show.name.push('x');
    assert_eq!(
        show.validate(),
        Err(ModelError::TextSize(
            u32::try_from(MAX_TEXT_BYTES + 1).unwrap()
        ))
    );
    show.name.clear();
    show.channels.push(Channel::new(
        ChannelId::generate(),
        "y".repeat(MAX_TEXT_BYTES + 2),
        Width::Mono,
    ));
    assert!(matches!(show.validate(), Err(ModelError::TextSize(_))));
}

/// The lookup for many parameters in a row, and the strip walk that
/// validation, capture and the plan use, give what the show gives for one
/// parameter: the same value, values, error and owner. Also on a show that
/// does not validate: a second send to a bus, a send to no bus, an insert
/// with no instance and an instance in two inserts.
#[test]
fn a_lookup_gives_what_the_show_gives() {
    let mut broken = example_show();
    let kick = broken.channels.iter_mut().find(|ch| ch.id == KICK).unwrap();
    let mut second = BusSend::new(MAIN, Tap::PreFader);
    second.level_db = -6.0;
    kick.sends.push(second);
    kick.sends
        .push(BusSend::new(BusId::generate(), Tap::PostFader));
    broken.fx.retain(|fx| fx.id != COMP);
    let free = broken.buses[0].inserts.iter().position(Option::is_none);
    broken.buses[0].inserts[free.unwrap()] = Some(HPF);
    for show in [example_show(), broken] {
        let lookup = show.lookup();
        for strip in show.strips().map(lambda_model::Strip::strip_ref) {
            for (target, found) in lookup.strip_values(strip) {
                assert_eq!(found, show.param(&target), "{target:?}");
                assert_eq!(lookup.param(&target), show.param(&target));
                assert_eq!(lookup.known_value(&target), show.known_value(&target));
                assert_eq!(lookup.owner(&target), show.owner(&target));
            }
        }
    }
}

/// Architecture section 6, "Limits": the wide length bounds the encoded
/// show after any parameter set that adds no key, also a set that widens a
/// float (0.5 to 0.1) or fills a section that the document left out (the
/// generator).
#[test]
fn no_parameter_set_makes_a_show_longer_than_its_wide_length() {
    use lambda_model::GeneratorParam;

    let mut show = example_show();
    let wide = cbor::wide_len(&show);
    assert_eq!(cbor::encoded_len(&show), cbor::encode(&show).len());
    assert!(wide > cbor::encoded_len(&show));
    let channel = show.channels[0].id;
    let sets = [
        (
            ParamRef::Channel(channel, ChannelParam::Pan),
            ParamValue::Number(0.1),
        ),
        (
            ParamRef::Channel(channel, ChannelParam::Fader),
            ParamValue::Number(-3.3),
        ),
        (
            ParamRef::Generator(GeneratorParam::Level),
            ParamValue::Number(-27.7),
        ),
        (
            ParamRef::Generator(GeneratorParam::Frequency),
            ParamValue::Number(1234.5),
        ),
    ]
    .map(|(target, value)| ParamSet {
        target,
        value,
        ramp: None,
    });
    let before = cbor::encoded_len(&show);
    show.apply_sets(&sets).unwrap();
    assert!(cbor::encoded_len(&show) > before);
    assert!(cbor::encoded_len(&show) <= wide);
    assert_eq!(cbor::wide_len(&show), wide, "values do not change it");
}

/// Metered taps (decision 6 of the console features plan): the main
/// starters meter main after its fader, a show holds at most 4 taps, each
/// once, a mark stays in its range, and a removed strip leaves the list.
#[test]
fn metered_taps_follow_their_rules() {
    use lambda_model::{Edit, LoudnessMarks, LoudnessTap, MeterTap, ModelError, StripRef};

    for starter in Starter::ALL {
        let mut show = Show::new(
            ShowId::generate(),
            "New",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        show.apply(&starter.edits(2, 2).unwrap()).unwrap();
        let expected: Vec<LoudnessTap> = show
            .buses
            .iter()
            .filter(|bus| {
                matches!(starter, Starter::MainOnly | Starter::FrontOfHouse) && bus.name == "Main"
            })
            .map(|bus| LoudnessTap {
                strip: StripRef::Bus(bus.id),
                tap: MeterTap::PostFader,
            })
            .collect();
        assert_eq!(show.loudness.taps, expected, "{starter:?}");
    }

    let mut show = Show::new(
        ShowId::generate(),
        "New",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    show.apply(&Starter::FrontOfHouse.edits(8, 2).unwrap())
        .unwrap();
    let ids: Vec<_> = show.channels.iter().map(|channel| channel.id).collect();
    let tap = |index: usize| LoudnessTap {
        strip: StripRef::Channel(ids[index]),
        tap: MeterTap::PreFader,
    };
    let add = |tap| Edit::SetLoudnessTap { tap, on: true };
    show.apply(&[add(tap(0)), add(tap(0)), add(tap(1)), add(tap(2))])
        .unwrap();
    assert_eq!(show.loudness.taps.len(), 4, "adding a tap twice keeps one");
    assert_eq!(
        show.clone().apply(&[add(tap(3))]),
        Err(ModelError::LoudnessTaps(5))
    );
    let loud = LoudnessMarks {
        target_lufs: Some(6.0),
        true_peak_db: None,
    };
    assert_eq!(
        show.clone().apply(&[Edit::SetLoudnessMarks(loud)]),
        Err(ModelError::LoudnessMark)
    );
    let gone = ids[1];
    show.apply(&[Edit::RemoveChannel(gone)]).unwrap();
    assert!(
        show.loudness
            .taps
            .iter()
            .all(|tap| tap.strip != StripRef::Channel(gone))
    );
    assert_eq!(show.loudness.taps.len(), 3);
}
