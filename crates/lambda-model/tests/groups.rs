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
    Ramp, RecallScope, SceneId, ScopeRule, SoloMode, StripRef, StripSet, U7, load_show,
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
        Edit::SetSoloMode(SoloMode::Exclusive, lambda_model::CueId::A),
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
/// MIDI bindings and layer columns with it; a scene body keeps its values,
/// and a recall skips them.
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
    let scene = show
        .capture_scene(SceneId(Uuid::from_u128(0x4f)), 9, "Song", Ramp::ZERO, scope)
        .unwrap();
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
    let scene = show.scenes.last().unwrap().clone();
    let mut body = show.scene_content(&scene).unwrap();
    assert!(
        body.values
            .iter()
            .any(|s| s.target == ParamRef::DcaFader(DRUMS))
    );
    for setting in &mut body.values {
        if matches!(setting.target, ParamRef::DcaFader(_)) {
            setting.value = ParamValue::Number(-5.0);
        }
    }
    let plan = show.plan_recall(&scene, &body);
    let targets: Vec<ParamRef> = plan.start.iter().map(|set| set.target).collect();
    assert!(!targets.contains(&ParamRef::DcaFader(DRUMS)));
    assert!(targets.contains(&ParamRef::DcaFader(VOCALS)));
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
    let scene = show
        .capture_scene(
            SceneId(Uuid::from_u128(0x4e)),
            8,
            "Song",
            Ramp::ZERO,
            groups,
        )
        .unwrap();
    let body = show.scene_content(&scene).unwrap();
    let targets: Vec<ParamRef> = body.values.iter().map(|s| s.target).collect();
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
    let plan = show.plan_recall(&scene, &body);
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
    // map(18): keys 0 to 16 and the scene data.
    assert_eq!(bytes[0], 0xb2);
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
    // map(20): keys 0 to 18 and the scene data.
    assert_eq!(bytes[0], 0xb4);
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

/// Finding A3: the fade rule counts the acting level of the path, not
/// only the switch's own fader. A strip that a scene unmutes while its DCA
/// fades up opens at the start, so the fade is heard. A strip that a scene
/// mutes while its own fader goes up but its DCA goes down further fades
/// down: it mutes at the end.
#[test]
fn the_fade_rule_counts_the_dcas_of_the_strip() {
    use lambda_model::ChannelParam::{Fader, Mute};

    let mut show = grouped();
    show.safes = RecallScope::default();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let (kick, vox) = (ParamRef::Channel(KICK, Mute), ParamRef::Channel(VOX, Mute));
    let scene = |show: &mut lambda_model::Show, sets: &[ParamSet]| {
        let mut stored = show.clone();
        stored.apply_sets(sets).unwrap();
        let id = SceneId::generate();
        let scene = (stored.capture_scene(id, 1, "", ramp, RecallScope::everything())).unwrap();
        let body = stored.scene_content(&scene).unwrap();
        show.plan_recall(&scene, &body)
    };
    show.apply_sets(&[
        set(vox, ParamValue::Switch(true)),
        set(ParamRef::DcaFader(DRUMS), ParamValue::Number(-40.0)),
    ])
    .unwrap();
    let fade_in = scene(
        &mut show,
        &[
            set(vox, ParamValue::Switch(false)),
            set(ParamRef::DcaFader(DRUMS), ParamValue::Number(0.0)),
        ],
    );
    assert!(
        fade_in.start.iter().any(|set| set.target == vox),
        "{fade_in:?}"
    );

    show.apply_sets(&[set(ParamRef::DcaFader(DRUMS), ParamValue::Number(0.0))])
        .unwrap();
    let fade_out = scene(
        &mut show,
        &[
            set(kick, ParamValue::Switch(true)),
            set(ParamRef::Channel(KICK, Fader), ParamValue::Number(5.0)),
            set(ParamRef::DcaFader(DRUMS), ParamValue::Number(-20.0)),
        ],
    );
    assert!(
        fade_out.end.iter().any(|set| set.target == kick),
        "{fade_out:?}"
    );
}

/// Finding R3, the mute hold invariant (`lambda_model::scene`, "Mute
/// holds"): a strip whose acting mute is the same before and after a ramped
/// recall keeps it for the whole ramp. Every combination: join, leave, stay
/// in or stay out of a mute group or a DCA whose mute turns off, turns on,
/// stays on or stays off; the strip's own mute off, on, or turning either
/// way; and no fade, a fade-in or a fade-out of its level (the strip's
/// fader for a mute group, the DCA fader for a DCA).
#[test]
fn a_ramped_recall_never_changes_a_mute_that_is_the_same_before_and_after() {
    use lambda_model::ChannelParam::{Fader, Mute};

    const GROUP: MuteGroupId = MuteGroupId(Uuid::from_u128(0x94));
    let strip = StripRef::Channel(VOX);
    let ramp = Ramp::from_ms(1_000).unwrap();
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::ALL,
    }]);
    let pairs = [(true, false), (false, true), (true, true), (false, false)];
    let mut checked = 0;
    for dca in [false, true] {
        let group = if dca {
            GroupRef::Dca(DRUMS)
        } else {
            GroupRef::Mute(GROUP)
        };
        let switch = if dca {
            ParamRef::DcaMute(DRUMS)
        } else {
            ParamRef::MuteGroup(GROUP)
        };
        let level = if dca {
            ParamRef::DcaFader(DRUMS)
        } else {
            ParamRef::Channel(VOX, Fader)
        };
        for (was_member, member) in pairs {
            for (was_on, on) in pairs {
                for (was_own, own) in pairs {
                    for (was_db, db) in [(0.0, 0.0), (-40.0, 0.0), (0.0, -40.0)] {
                        // One state of the show: its membership, switches
                        // and level.
                        let state = |member: bool, on: bool, own: bool, db: f32| {
                            let mut show = example_show();
                            show.safes = RecallScope::default();
                            show.apply(&[
                                Edit::AddDca {
                                    dca: Dca::new(DRUMS, "Drums"),
                                    at: 0,
                                },
                                Edit::AddMuteGroup {
                                    group: MuteGroup::new(GROUP, "Band"),
                                    at: 0,
                                },
                                Edit::SetMember {
                                    group,
                                    strip,
                                    member,
                                },
                            ])
                            .unwrap();
                            show.apply_sets(&[
                                set(switch, ParamValue::Switch(on)),
                                set(ParamRef::Channel(VOX, Mute), ParamValue::Switch(own)),
                                set(level, ParamValue::Number(db)),
                            ])
                            .unwrap();
                            show
                        };
                        let mut after = state(member, on, own, db);
                        let id = SceneId(Uuid::from_u128(0x4f));
                        let scene = (after.capture_scene(id, 1, "", ramp, scope.clone())).unwrap();
                        let body = after.scene_content(&scene).unwrap();
                        let before = state(was_member, was_on, was_own, was_db);
                        let plan = before.plan_recall(&scene, &body);
                        let edits = before.plan_member_recall(&scene, &body);
                        let holds = before.mute_holds(&edits, &plan.start, &plan.end, &|strip| {
                            before.acting_mute(strip)
                        });
                        let mut start = before.clone();
                        start.apply(&edits).unwrap();
                        start.apply_sets(&plan.start).unwrap();
                        let mut end = start.clone();
                        end.apply_sets(&plan.end).unwrap();
                        for each in before.strips().map(lambda_model::Strip::strip_ref) {
                            let (was, now) = (before.acting_mute(each), end.acting_mute(each));
                            assert_eq!(now, after.acting_mute(each), "the recall ends right");
                            if was != now {
                                continue;
                            }
                            let ramp = (holds.iter().find(|(held, _)| *held == each))
                                .map_or_else(|| start.acting_mute(each), |&(_, muted)| muted);
                            assert_eq!(
                                ramp, was,
                                "{each:?} during the ramp: dca {dca}, member \
                                 {was_member}->{member}, on {was_on}->{on}, own \
                                 {was_own}->{own}, level {was_db}->{db}"
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(checked > 0);
}
