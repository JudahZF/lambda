//! The example show: it uses every part of the model. `lambda-protocol`
//! tests include this file too.

use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use lambda_model::{
    Aes67, Aes67Receive, Aes67Send, Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId,
    ChannelParam, ChannelTemplate, ClockSource, CueId, CueSource, DirectTap, FxId, FxInstance,
    FxKind, GroupSet, InputPatch, IoChannel, KeySource, Layer, LayerId, LayerItem, LayerSize,
    Layers, MainColumn, MidiAction, MidiBinding, MidiChannel, MidiMap, MidiMessage, MidiPattern,
    MulticastGroup, OutputPatch, OutputSource, PacketTime, ParamGroup, ParamRef, ParamValues,
    PluginParamId, PluginPlatform, PluginRef, Ramp, RecallScope, ReceiveDelay, SampleRate, SceneId,
    ScopeRule, Show, ShowId, Solo, SourceSide, StreamId, StripRef, StripSet, Tap, TemplateFx,
    TemplateId, U7, Width,
};
use uuid::Uuid;

pub const KICK: ChannelId = ChannelId(Uuid::from_u128(0x11));
pub const VOX: ChannelId = ChannelId(Uuid::from_u128(0x12));
pub const KEYS: ChannelId = ChannelId(Uuid::from_u128(0x13));
pub const MAIN: BusId = BusId(Uuid::from_u128(0x21));
pub const MON: BusId = BusId(Uuid::from_u128(0x22));
pub const VERB: BusId = BusId(Uuid::from_u128(0x23));
pub const HPF: FxId = FxId(Uuid::from_u128(0x31));
pub const COMP: FxId = FxId(Uuid::from_u128(0x32));
pub const EQ: FxId = FxId(Uuid::from_u128(0x33));
pub const REVERB: FxId = FxId(Uuid::from_u128(0x34));
pub const PLUGIN: FxId = FxId(Uuid::from_u128(0x37));
pub const VERSE: SceneId = SceneId(Uuid::from_u128(0x41));
pub const VOCAL: TemplateId = TemplateId(Uuid::from_u128(0x51));
pub const STAGE: StreamId = StreamId(Uuid::from_u128(0x71));
pub const MIX: StreamId = StreamId(Uuid::from_u128(0x72));
pub const MULTITRACK: StreamId = StreamId(Uuid::from_u128(0x73));
pub const FRONT: LayerId = LayerId(Uuid::from_u128(0x81));
pub const MONITORS: LayerId = LayerId(Uuid::from_u128(0x82));

/// A Windows plug-in with a state, one set value and a latency reserve.
pub fn example_plugin() -> FxInstance {
    let mut fx = FxInstance::plugin(
        PLUGIN,
        Width::Stereo,
        PluginRef {
            class_id: "565354416D7031746F6E650000000000".into(),
            name: "Tone".into(),
            vendor: "Example Audio".into(),
            version: "1.2.0".into(),
            platform: PluginPlatform::Windows,
        },
    );
    let data = fx.plugin.as_mut().expect("a plug-in instance");
    data.state = vec![1, 2, 3, 4].into();
    data.values.0.insert(PluginParamId(7), 0.75);
    data.reserve = 32;
    fx
}

/// A valid show that uses every part of the model.
#[allow(clippy::too_many_lines, reason = "one fixture for the whole model")]
pub fn example_show() -> Show {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Example",
        SampleRate::Hz96000,
        ClockSource::Local("Interface UID".into()),
    );

    let mut kick = Channel::new(KICK, "Kick", Width::Mono);
    kick.inserts[0] = Some(HPF);
    kick.inserts[1] = Some(COMP);
    kick.trim_db = 3.5;
    kick.invert[0] = true;
    kick.fader_db = -5.0;
    kick.sends = vec![
        BusSend::new(MAIN, Tap::PostFader),
        BusSend::new(MON, Tap::PreFader),
    ];
    let mut vox = Channel::new(VOX, "Vox", Width::Mono);
    vox.inserts[2] = Some(EQ);
    vox.align_ms = 1.25;
    vox.pan = -30.0;
    vox.sends = vec![
        BusSend::new(MAIN, Tap::PostFader),
        BusSend::new(VERB, Tap::PostFader),
    ];
    vox.sends[1].level_db = -12.0;
    let mut keys = Channel::new(KEYS, "Keys", Width::Stereo);
    keys.fader_db = f32::NEG_INFINITY;
    keys.solo = Solo::Pfl;
    keys.sends = vec![BusSend::new(MAIN, Tap::PostFader)];
    keys.inserts[1] = Some(PLUGIN);
    show.channels = vec![kick, vox, keys];

    let main = Bus::new(MAIN, BusPreset::Main, Width::Stereo, BusProfile::In64);
    let mon = Bus::new(MON, BusPreset::Aux, Width::Mono, BusProfile::In32);
    let mut verb = Bus::new(VERB, BusPreset::FxReturn, Width::Stereo, BusProfile::In32);
    verb.inserts[0] = Some(REVERB);
    verb.sends = vec![BusSend::new(MAIN, Tap::PostFader)];
    show.buses = vec![main, mon, verb];

    let mut comp = FxInstance::new(COMP, FxKind::Compressor, Width::Mono);
    let first = FxKind::Compressor.params()[0];
    comp.params.0.insert(first.id, first.max);
    // A stereo key on a mono compressor.
    comp.key = Some(KeySource {
        strip: StripRef::Channel(KEYS),
        tap: DirectTap::PreFader,
    });
    show.fx = vec![
        FxInstance::new(HPF, FxKind::HpLp, Width::Mono),
        comp,
        FxInstance::new(EQ, FxKind::Eq4, Width::Mono),
        FxInstance::new(REVERB, FxKind::Reverb, Width::Stereo),
        example_plugin(),
    ];

    show.cue.idle = CueSource::Bus(MAIN);
    show.cue.level_db = -6.0;
    let input = |channel, side, n| InputPatch {
        channel,
        side,
        input: IoChannel(n),
    };
    show.patch.inputs = vec![
        input(KICK, SourceSide::A, 0),
        input(VOX, SourceSide::A, 1),
        input(VOX, SourceSide::B, 5),
        input(KEYS, SourceSide::A, 2),
    ];
    let output = |source, n| OutputPatch {
        source,
        output: IoChannel(n),
        group: None,
    };
    show.patch.outputs = vec![
        output(OutputSource::Bus(MAIN), 0),
        output(OutputSource::Bus(MON), 2),
        output(OutputSource::Cue(CueId::A), 4),
        output(
            OutputSource::Direct {
                channel: KICK,
                tap: DirectTap::PreInsert,
            },
            6,
        ),
    ];

    show.templates = vec![ChannelTemplate {
        id: VOCAL,
        name: "Vocal".into(),
        inserts: vec![
            Some(TemplateFx {
                kind: FxKind::HpLp,
                params: ParamValues::default(),
                bypass: false,
                disabled: false,
                uncompensated: false,
            }),
            None,
            Some(TemplateFx {
                kind: FxKind::Compressor,
                params: ParamValues::defaults(FxKind::Compressor),
                bypass: true,
                disabled: false,
                uncompensated: false,
            }),
        ],
    }];

    let scene = show
        .capture_scene(
            VERSE,
            1,
            "Verse",
            Ramp::from_ms(1500).unwrap(),
            RecallScope::everything(),
        )
        .unwrap();
    show.scenes = vec![scene];
    show.safes = RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![StripRef::Channel(KICK)]),
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);

    let ch1 = MidiChannel::new(0).unwrap();
    show.midi = MidiMap(vec![
        MidiBinding {
            pattern: MidiPattern {
                channel: ch1,
                message: MidiMessage::ControlChange(U7::new(7).unwrap()),
            },
            action: MidiAction::SetParam {
                target: ParamRef::Channel(VOX, ChannelParam::Fader),
                min: -60.0,
                max: 10.0,
            },
        },
        MidiBinding {
            pattern: MidiPattern {
                channel: ch1,
                message: MidiMessage::Note(U7::new(36).unwrap()),
            },
            action: MidiAction::ToggleMute(StripRef::Channel(KICK)),
        },
        MidiBinding {
            pattern: MidiPattern {
                channel: ch1,
                message: MidiMessage::ProgramChange(U7::new(1).unwrap()),
            },
            action: MidiAction::RecallScene(VERSE),
        },
    ]);
    show.osc.enabled = true;

    // 96 kHz: at most 5 channels at 1 ms and 40 at 125 µs.
    show.aes67 = Aes67 {
        receives: vec![Aes67Receive {
            id: STAGE,
            session: "Stage box".into(),
            input: IoChannel(8),
        }],
        sends: vec![
            Aes67Send {
                id: MIX,
                session: "Lambda mix".into(),
                channels: NonZeroU8::new(5).unwrap(),
                output: IoChannel(0),
                packet_time: PacketTime::Ms1,
                group: MulticastGroup::new(Ipv4Addr::new(239, 69, 1, 2)),
            },
            Aes67Send {
                id: MULTITRACK,
                session: "Lambda multitrack".into(),
                channels: NonZeroU8::new(40).unwrap(),
                output: IoChannel(5),
                packet_time: PacketTime::Us125,
                group: None,
            },
        ],
        delay: ReceiveDelay::from_us(3_000).unwrap(),
    };
    show.layers = Layers {
        size: LayerSize::Sixteen,
        layers: vec![
            Layer {
                id: FRONT,
                columns: vec![
                    Some(LayerItem::Channel(KICK)),
                    None,
                    Some(LayerItem::Channel(VOX)),
                    Some(LayerItem::Bus(MAIN)),
                ],
            },
            Layer {
                id: MONITORS,
                columns: vec![Some(LayerItem::Bus(MON))],
            },
        ],
        main: Some(vec![
            MainColumn::Mix,
            MainColumn::Bus(MAIN),
            MainColumn::Cue,
        ]),
    };
    show
}

/// Rewrites the body of the scene at `at` with `change`, in the show's own
/// scene data.
#[allow(dead_code, reason = "not every test binary changes a body")]
pub fn change_body(
    show: &mut Show,
    at: usize,
    change: impl FnOnce(&mut lambda_model::SceneContent),
) {
    let mut content = show.scene_content(&show.scenes[at]).unwrap();
    change(&mut content);
    (show.scenes[at].body, show.scenes[at].counts) = content.write(&mut show.scene_data).unwrap();
}

/// The stored values of scene `id`, from the show's own scene data.
#[allow(dead_code, reason = "not every test binary reads a body")]
pub fn stored(show: &Show, id: SceneId) -> Vec<lambda_model::Setting> {
    show.scene_content(show.scene(id).unwrap()).unwrap().values
}
