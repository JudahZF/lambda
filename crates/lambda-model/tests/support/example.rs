//! The example show: it uses every part of the model. `lambda-protocol`
//! tests include this file too.

use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ChannelTemplate,
    ClockSource, CueSource, DirectTap, FxId, FxInstance, FxKind, GroupSet, InputPatch, InsertCount,
    IoChannel, MidiAction, MidiBinding, MidiChannel, MidiMap, MidiMessage, MidiPattern,
    OutputPatch, OutputSource, ParamGroup, ParamRef, ParamValues, Ramp, RecallScope, SampleRate,
    Scene, SceneId, ScopeRule, Show, ShowId, Solo, SourceSide, StripRef, StripSet, Tap, TemplateFx,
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
pub const VERSE: SceneId = SceneId(Uuid::from_u128(0x41));
pub const VOCAL: TemplateId = TemplateId(Uuid::from_u128(0x51));

/// A valid show that uses every part of the model.
#[allow(clippy::too_many_lines, reason = "one fixture for the whole model")]
pub fn example_show() -> Show {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Example",
        SampleRate::Hz96000,
        ClockSource::Local("Interface UID".into()),
    );

    let mut kick = Channel::new(KICK, "Kick", Width::Mono, InsertCount::Four);
    kick.inserts[0] = Some(HPF);
    kick.inserts[1] = Some(COMP);
    kick.trim_db = 3.5;
    kick.invert[0] = true;
    kick.fader_db = -5.0;
    kick.sends = vec![
        BusSend::new(MAIN, Tap::PostFader),
        BusSend::new(MON, Tap::PreFader),
    ];
    let mut vox = Channel::new(VOX, "Vox", Width::Mono, InsertCount::Eight);
    vox.inserts[2] = Some(EQ);
    vox.align_ms = 1.25;
    vox.pan = -30.0;
    vox.sends = vec![
        BusSend::new(MAIN, Tap::PostFader),
        BusSend::new(VERB, Tap::PostFader),
    ];
    vox.sends[1].level_db = -12.0;
    let mut keys = Channel::new(KEYS, "Keys", Width::Stereo, InsertCount::Four);
    keys.fader_db = f32::NEG_INFINITY;
    keys.solo = Solo::Pfl;
    keys.sends = vec![BusSend::new(MAIN, Tap::PostFader)];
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
    show.fx = vec![
        FxInstance::new(HPF, FxKind::HpLp, Width::Mono),
        comp,
        FxInstance::new(EQ, FxKind::Eq4, Width::Mono),
        FxInstance::new(REVERB, FxKind::Reverb, Width::Stereo),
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
    };
    show.patch.outputs = vec![
        output(OutputSource::Bus(MAIN), 0),
        output(OutputSource::Bus(MON), 2),
        output(OutputSource::Cue, 4),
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
            }),
            None,
            Some(TemplateFx {
                kind: FxKind::Compressor,
                params: ParamValues::defaults(FxKind::Compressor),
            }),
        ],
    }];

    let scene = Scene::capture(
        &show,
        VERSE,
        1,
        "Verse",
        Ramp::from_ms(1500).unwrap(),
        RecallScope::everything(),
    );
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
    show
}
