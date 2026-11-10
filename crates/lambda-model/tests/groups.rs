//! DCA groups, mute groups, the monitor values of the cue bus and the
//! layer columns that hold groups.

#![allow(clippy::float_cmp, reason = "the tests check exact stored values")]

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Colour, CueBus, CueParam, Dca, DcaId, Edit, GroupRef, GroupSet, Layer, LayerId, LayerItem,
    MAX_DCAS, MAX_MUTE_GROUPS, MidiAction, MidiBinding, MidiChannel, MidiMessage, MidiPattern,
    ModelError, MuteGroup, MuteGroupId, ObjectRef, ParamGroup, ParamRef, ParamSet, ParamValue,
    Ramp, RecallScope, Scene, SceneId, ScopeRule, SoloMode, StripRef, StripSet, U7, load_show,
};
use uuid::Uuid;

use example::*;

const DRUMS: DcaId = DcaId(Uuid::from_u128(0x91));
const VOCALS: DcaId = DcaId(Uuid::from_u128(0x92));
const BAND: MuteGroupId = MuteGroupId(Uuid::from_u128(0x93));

/// The example show with a drums DCA (Kick and Vox), a vocals DCA (Vox)
/// and a band mute group (Kick and Keys).
fn grouped() -> lambda_model::Show {
    let mut show = example_show();
    let mut drums = Dca::new(DRUMS, "Drums");
    drums.members = vec![StripRef::Channel(KICK), StripRef::Channel(VOX)];
    let mut vocals = Dca::new(VOCALS, "Vocals");
    vocals.members = vec![StripRef::Channel(VOX)];
    let mut band = MuteGroup::new(BAND, "Band");
    band.members = vec![StripRef::Channel(KICK), StripRef::Channel(KEYS)];
    show.apply(&[
        Edit::AddDca { dca: drums, at: 0 },
        Edit::AddDca { dca: vocals, at: 1 },
        Edit::AddMuteGroup { group: band, at: 0 },
    ])
    .unwrap();
    show
}

fn set(target: ParamRef, value: ParamValue) -> ParamSet {
    ParamSet {
        target,
        value,
        ramp: None,
    }
}

/// The group edits change order, names, colour and members, and a member
/// edit that changes nothing is valid. A missing group or strip, or a strip
/// listed twice in a document, is an error.
#[test]
fn group_edits_change_order_names_and_members() {
    let mut show = grouped();
    let dca = GroupRef::Dca(DRUMS);
    show.apply(&[
        Edit::MoveGroup { group: dca, to: 1 },
        Edit::RenameGroup {
            group: dca,
            name: "Kit".into(),
        },
        Edit::SetDcaColour {
            dca: DRUMS,
            colour: Colour { r: 1, g: 2, b: 3 },
        },
        Edit::SetMember {
            group: dca,
            strip: StripRef::Channel(VOX),
            member: false,
        },
        Edit::SetMember {
            group: dca,
            strip: StripRef::Bus(MON),
            member: true,
        },
        Edit::SetMember {
            group: dca,
            strip: StripRef::Bus(MON),
            member: true,
        },
        Edit::SetSoloMode(SoloMode::Exclusive),
    ])
    .unwrap();
    let ids: Vec<DcaId> = show.dcas.iter().map(|dca| dca.id).collect();
    assert_eq!(ids, [VOCALS, DRUMS]);
    let kit = show.dca(DRUMS).unwrap();
    assert_eq!(kit.name, "Kit");
    assert_eq!(kit.colour, Colour { r: 1, g: 2, b: 3 });
    assert_eq!(
        kit.members,
        [StripRef::Channel(KICK), StripRef::Bus(MON)],
        "added once, in edit order"
    );
    assert_eq!(show.cue.solo_mode, SoloMode::Exclusive);

    let missing = MuteGroupId(Uuid::from_u128(0x99));
    assert_eq!(
        show.apply(&[Edit::RemoveGroup(GroupRef::Mute(missing))]),
        Err(ModelError::NotFound(ObjectRef::MuteGroup(missing)))
    );
    let gone = lambda_model::ChannelId(Uuid::from_u128(0x98));
    assert_eq!(
        show.apply(&[Edit::SetMember {
            group: dca,
            strip: StripRef::Channel(gone),
            member: true,
        }]),
        Err(ModelError::NotFound(ObjectRef::Channel(gone)))
    );
    let mut twice = show.clone();
    twice.mute_groups[0].members.push(StripRef::Channel(KICK));
    assert_eq!(
        twice.validate(),
        Err(ModelError::DuplicateMember {
            group: GroupRef::Mute(BAND),
            strip: StripRef::Channel(KICK),
        })
    );
}

/// A removed strip leaves every group it was in. A removed group takes its
/// scene values, MIDI bindings and layer columns with it.
#[test]
fn removals_purge_members_and_group_references() {
    let mut show = grouped();
    show.apply(&[Edit::RemoveChannel(KICK)]).unwrap();
    assert_eq!(show.dca(DRUMS).unwrap().members, [StripRef::Channel(VOX)]);
    assert_eq!(
        show.mute_group(BAND).unwrap().members,
        [StripRef::Channel(KEYS)]
    );

    let scope = RecallScope::everything();
    let scene = Scene::capture(
        &show,
        SceneId(Uuid::from_u128(0x4f)),
        9,
        "Song",
        Ramp::ZERO,
        scope,
    );
    let binding = MidiBinding {
        pattern: MidiPattern {
            channel: MidiChannel::new(0).unwrap(),
            message: MidiMessage::ControlChange(U7::new(20).unwrap()),
        },
        action: MidiAction::SetParam {
            target: ParamRef::DcaFader(DRUMS),
            min: -60.0,
            max: 10.0,
        },
    };
    let mut midi = show.midi.clone();
    midi.0.push(binding);
    let layer = Layer {
        id: LayerId(Uuid::from_u128(0x8f)),
        columns: vec![
            Some(LayerItem::Dca(DRUMS)),
            Some(LayerItem::MuteGroup(BAND)),
        ],
    };
    show.apply(&[
        Edit::PutScene(scene),
        Edit::SetMidiMap(midi),
        Edit::PutLayer(layer.clone()),
    ])
    .unwrap();
    show.apply(&[Edit::RemoveGroup(GroupRef::Dca(DRUMS))])
        .unwrap();
    let values = &show.scenes.last().unwrap().values;
    assert!(!values.iter().any(
        |s| matches!(s.target, ParamRef::DcaFader(id) | ParamRef::DcaMute(id) if id == DRUMS)
    ));
    assert!(
        values
            .iter()
            .any(|s| s.target == ParamRef::DcaFader(VOCALS))
    );
    assert!(!show.midi.0.contains(&binding));
    let kept = show
        .layers
        .layers
        .iter()
        .find(|l| l.id == layer.id)
        .unwrap();
    assert_eq!(kept.columns, [None, Some(LayerItem::MuteGroup(BAND))]);
}

/// A scene stores the DCA faders and mutes and the mute group switches in
/// the Groups group, never membership, and recalls them. Only a rule for
/// every strip holds the Groups group.
#[test]
fn scenes_store_group_values_in_the_groups_group() {
    let mut show = grouped();
    assert_eq!(ParamRef::DcaFader(DRUMS).group(), Some(ParamGroup::Groups));
    assert_eq!(ParamRef::Cue(CueParam::Dim).group(), None);
    show.apply_sets(&[
        set(ParamRef::DcaFader(DRUMS), ParamValue::Number(-10.0)),
        set(ParamRef::MuteGroup(BAND), ParamValue::Switch(true)),
    ])
    .unwrap();
    let groups = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY.with(ParamGroup::Groups),
    }]);
    let scene = Scene::capture(
        &show,
        SceneId(Uuid::from_u128(0x4e)),
        8,
        "Song",
        Ramp::ZERO,
        groups,
    );
    let targets: Vec<ParamRef> = scene.values.iter().map(|s| s.target).collect();
    assert_eq!(
        targets,
        [
            ParamRef::DcaFader(DRUMS),
            ParamRef::DcaMute(DRUMS),
            ParamRef::DcaFader(VOCALS),
            ParamRef::DcaMute(VOCALS),
            ParamRef::MuteGroup(BAND),
        ]
    );
    let only = RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![StripRef::Channel(KICK)]),
        groups: GroupSet::EMPTY.with(ParamGroup::Groups),
    }]);
    assert!(show.capture(&only).is_empty(), "groups belong to no strip");

    show.apply_sets(&[
        set(ParamRef::DcaFader(DRUMS), ParamValue::Number(0.0)),
        set(ParamRef::MuteGroup(BAND), ParamValue::Switch(false)),
    ])
    .unwrap();
    show.apply(&[Edit::SetMember {
        group: GroupRef::Dca(DRUMS),
        strip: StripRef::Channel(KICK),
        member: false,
    }])
    .unwrap();
    let plan = show.plan_recall(&scene);
    assert_eq!(
        plan.start,
        [
            set(ParamRef::DcaFader(DRUMS), ParamValue::Number(-10.0)),
            set(ParamRef::MuteGroup(BAND), ParamValue::Switch(true)),
        ],
        "a fader and a mute that turns on start the recall"
    );
    assert!(plan.end.is_empty());
    show.apply_sets(&plan.start).unwrap();
    assert_eq!(
        show.dca(DRUMS).unwrap().members,
        [StripRef::Channel(VOX)],
        "a recall keeps membership"
    );
}

/// A show without groups and with a default cue bus writes no key 17 or
/// 18 and no cue key past 1, so older documents load unchanged. Groups and
/// monitor values round trip.
#[test]
fn documents_leave_out_default_groups_and_monitor_values() {
    let show = example_show();
    let bytes = cbor::encode(&show);
    // map(17): keys 0 to 16.
    assert_eq!(bytes[0], 0xb1);
    let cue: CueBus = cbor::decode(&cbor::encode(&CueBus::default())).unwrap();
    assert_eq!(cue, CueBus::default());
    // map(2): keys 0 and 1 only.
    assert_eq!(cbor::encode(&CueBus::default())[0], 0xa2);
    assert_eq!(cue.dim_db, -20.0);

    let mut show = grouped();
    show.apply_sets(&[
        set(ParamRef::Cue(CueParam::Dim), ParamValue::Switch(true)),
        set(ParamRef::Cue(CueParam::DimLevel), ParamValue::Number(-30.0)),
        set(ParamRef::Cue(CueParam::Mono), ParamValue::Switch(true)),
        set(ParamRef::Cue(CueParam::PflTrim), ParamValue::Number(-6.0)),
    ])
    .unwrap();
    let bytes = cbor::encode(&show);
    // map(19): keys 0 to 18.
    assert_eq!(bytes[0], 0xb3);
    assert_eq!(load_show(&bytes), Ok(show));

    let mut wrong = grouped();
    wrong.cue.pfl_trim_db = 3.0;
    assert_eq!(
        wrong.validate(),
        Err(ModelError::OutOfRange {
            target: ParamRef::Cue(CueParam::PflTrim),
            value: 3.0,
        })
    );
}

/// A strip shows which groups mute it: the muted DCA groups, then the mute
/// groups that are on, apart from its own mute.
#[test]
fn muted_by_lists_the_groups_that_mute_a_strip() {
    let mut show = grouped();
    let kick = StripRef::Channel(KICK);
    let vox = StripRef::Channel(VOX);
    assert!(show.muted_by(kick).is_empty());
    assert!(!show.acting_mute(kick));
    show.apply_sets(&[
        set(ParamRef::MuteGroup(BAND), ParamValue::Switch(true)),
        set(ParamRef::DcaMute(DRUMS), ParamValue::Switch(true)),
    ])
    .unwrap();
    assert_eq!(
        show.muted_by(kick),
        [GroupRef::Dca(DRUMS), GroupRef::Mute(BAND)]
    );
    assert_eq!(show.muted_by(vox), [GroupRef::Dca(DRUMS)]);
    assert!(show.muted_by(StripRef::Bus(MAIN)).is_empty());
    assert!(show.acting_mute(vox) && !show.channel(VOX).unwrap().mute);
}

/// A show holds at most 24 DCA groups and 16 mute groups.
#[test]
fn group_counts_have_limits() {
    let mut show = example_show();
    show.dcas = (0..=MAX_DCAS as u128)
        .map(|n| Dca::new(DcaId(Uuid::from_u128(0x2000 + n)), "DCA"))
        .collect();
    assert_eq!(show.validate(), Err(ModelError::TooManyDcas(25)));
    show.dcas.pop();
    show.validate().unwrap();
    show.mute_groups = (0..=MAX_MUTE_GROUPS as u128)
        .map(|n| MuteGroup::new(MuteGroupId(Uuid::from_u128(0x3000 + n)), "Mute"))
        .collect();
    assert_eq!(show.validate(), Err(ModelError::TooManyMuteGroups(17)));
}

/// A layer column holds a strip or a group. Strip items encode as strip
/// references did, and a column that names a missing group is dangling.
#[test]
fn layer_columns_hold_strips_and_groups() {
    assert_eq!(
        cbor::encode(&LayerItem::Bus(MAIN)),
        cbor::encode(&StripRef::Bus(MAIN))
    );
    assert_eq!(
        LayerItem::from(GroupRef::Mute(BAND)).group(),
        Some(GroupRef::Mute(BAND))
    );
    assert_eq!(LayerItem::Dca(DRUMS).strip(), None);
    let mut show = grouped();
    show.layers.layers[0].columns[1] = Some(LayerItem::Dca(DRUMS));
    show.validate().unwrap();
    let missing = DcaId(Uuid::from_u128(0x97));
    show.layers.layers[0].columns[1] = Some(LayerItem::Dca(missing));
    assert_eq!(
        show.validate(),
        Err(ModelError::Dangling {
            from: ObjectRef::Layer(FRONT),
            to: ObjectRef::Dca(missing),
        })
    );
}
