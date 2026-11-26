//! What a scene stores, Capture of part of the mix, Copy scope, Update
//! across scenes (relative), and old show documents with no record of what
//! a scene stores, no actions and no cue lists.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Capture, Channel, ChannelId, ChannelParam, Edit, ModelError, ParamGroup, ParamRef, ParamValue,
    Ramp, RecallScope, SceneId, SceneSet, ScopeRule, Show, StripRef, StripSet, Width, load_show,
};
use uuid::Uuid;

use example::*;

fn fader(channel: ChannelId) -> ParamRef {
    ParamRef::Channel(channel, ChannelParam::Fader)
}

fn rule(strips: StripSet, groups: &[ParamGroup]) -> RecallScope {
    RecallScope(vec![ScopeRule {
        strips,
        groups: groups.iter().copied().collect(),
    }])
}

/// The example show with scenes 1 to 4, which store the fader and mute of
/// every strip, Kick's fader at -10, -20, -30 and -40 dB.
fn faders_show() -> (Show, [SceneId; 4]) {
    let mut show = example_show();
    // The example's scene goes, with what names it.
    show.apply(&[Edit::RemoveScene(VERSE)]).unwrap();
    let ids = [1, 2, 3, 4].map(|n| SceneId(Uuid::from_u128(0x600 + n)));
    for (number, id) in (1..=4_u16).zip(ids) {
        show.channels[0].fader_db = -10.0 * f32::from(number);
        let scope = rule(StripSet::All, &[ParamGroup::FaderMute]);
        let scene = show
            .capture_scene(id, number, format!("S{number}"), Ramp::ZERO, scope)
            .unwrap();
        show.scenes.push(scene);
    }
    show.validate().unwrap();
    (show, ids)
}

/// The stored value of `target` in `scene`.
fn value(show: &Show, scene: SceneId, target: ParamRef) -> Option<ParamValue> {
    (stored(show, scene).into_iter())
        .find(|setting| setting.target == target)
        .map(|setting| setting.value)
}

/// Runs `capture` into `set` and applies the new heads.
fn capture(show: &mut Show, part: RecallScope, set: &SceneSet, reference: Option<SceneId>) {
    let reference = reference.map(|id| show.scene_content(show.scene(id).unwrap()).unwrap());
    let scenes = show.capture_scenes(set).unwrap();
    let run = Capture::new(show, part, reference.as_ref());
    let mut data = std::mem::take(&mut show.scene_data);
    let heads = run.run(&scenes, &mut data).unwrap();
    show.scene_data = data;
    let edits: Vec<Edit> = heads.into_iter().map(Edit::PutScene).collect();
    show.apply(&edits).unwrap();
}

/// Finding B1: a group turned on in a scope after the store holds no
/// values; the record of what the scene stores says so, and a capture of
/// that group of one strip stores it and keeps every other stored value.
/// A strip added after the store holds none of the every-strip groups.
#[test]
fn a_capture_of_one_group_keeps_the_other_values() {
    let (mut show, [first, ..]) = faders_show();
    let kick = StripRef::Channel(KICK);
    let mut scene = show.scene(first).unwrap().clone();
    scene.scope = rule(StripSet::All, &[ParamGroup::FaderMute, ParamGroup::Names]);
    show.apply(&[Edit::PutScene(scene)]).unwrap();
    let head = show.scene(first).unwrap();
    assert!(head.scope.contains(kick, ParamGroup::Names), "in scope");
    assert!(
        !head.stored().holds(kick, ParamGroup::Names),
        "nothing stored"
    );
    assert!(head.stored().holds(kick, ParamGroup::FaderMute));

    let before = stored(&show, first);
    show.channels[0].fader_db = 5.0;
    "Bass drum".clone_into(&mut show.channels[0].name);
    capture(
        &mut show,
        rule(StripSet::Only(vec![kick]), &[ParamGroup::Names]),
        &SceneSet::Only(vec![first]),
        None,
    );
    assert_eq!(stored(&show, first), before, "every value stays");
    let head = show.scene(first).unwrap();
    let names = show.scene_content(head).unwrap().names;
    assert_eq!(names.len(), 1);
    assert_eq!(names[0].name, "Bass drum");
    assert!(head.stored().holds(kick, ParamGroup::Names));
    assert!(
        !head
            .stored()
            .holds(StripRef::Channel(VOX), ParamGroup::Names)
    );

    let added = ChannelId(Uuid::from_u128(0x6ff));
    let channel = Channel::new(added, "Spare", Width::Mono);
    show.apply(&[Edit::AddChannel { channel, at: 0 }]).unwrap();
    let head = show.scene(first).unwrap();
    let spare = StripRef::Channel(added);
    assert!(head.scope.contains(spare, ParamGroup::FaderMute));
    assert!(!head.stored().holds(spare, ParamGroup::FaderMute));

    // A locked scene refuses a capture that names it.
    let mut locked = show.scene(first).unwrap().clone();
    locked.locked = true;
    show.apply(&[Edit::PutScene(locked)]).unwrap();
    assert_eq!(
        show.capture_scenes(&SceneSet::Only(vec![first])),
        Err(ModelError::SceneLocked(first))
    );
}

/// Copy scope gives each scene of the set the scope, keeps what each
/// stores, and skips a locked scene and the scene itself.
#[test]
fn copy_scope_skips_a_locked_scene() {
    let (mut show, [first, second, third, fourth]) = faders_show();
    let wide = rule(StripSet::All, &[ParamGroup::FaderMute, ParamGroup::Pan]);
    let mut source = show.scene(first).unwrap().clone();
    source.scope = wide.clone();
    let mut locked = show.scene(third).unwrap().clone();
    locked.locked = true;
    show.apply(&[Edit::PutScene(source), Edit::PutScene(locked)])
        .unwrap();
    let held = show.scene(second).unwrap().stored().into_owned();

    let edits = show.copy_scope_edits(first, &SceneSet::All).unwrap();
    show.apply(&edits).unwrap();
    assert_eq!(edits.len(), 2, "scenes 2 and 4");
    assert_eq!(show.scene(second).unwrap().scope, wide);
    assert_eq!(show.scene(fourth).unwrap().scope, wide);
    assert_ne!(show.scene(third).unwrap().scope, wide, "locked: skipped");
    let second = show.scene(second).unwrap();
    assert_eq!(*second.stored(), held, "the body holds what it held");
    assert!(
        !second
            .stored()
            .holds(StripRef::Channel(KICK), ParamGroup::Pan)
    );
}

/// Update across scenes, relative to scene 2: Kick's fader moves by its
/// change since scene 2 (-20 dB to -14 dB: +6 dB) in scenes 2 and 3 only,
/// within its range; the mute, also in the part, does not change, and a
/// scene that stores no fader gets none.
#[test]
#[allow(clippy::float_cmp, reason = "the sums are exact in f32")]
fn a_relative_update_moves_levels_across_a_range() {
    let (mut show, [first, second, third, fourth]) = faders_show();
    let empty = SceneId(Uuid::from_u128(0x6fe));
    let scene =
        (show.capture_scene(empty, 9, "Empty", Ramp::ZERO, RecallScope::default())).unwrap();
    show.apply(&[Edit::PutScene(scene)]).unwrap();
    show.channels[0].fader_db = -14.0;
    show.channels[0].mute = true;
    let kick = StripRef::Channel(KICK);
    let part = rule(StripSet::Only(vec![kick]), &[ParamGroup::FaderMute]);
    let range = SceneSet::Numbers { first: 2, last: 9 };
    capture(&mut show, part, &range, Some(second));
    let level = |show: &Show, scene| value(show, scene, fader(KICK));
    assert_eq!(level(&show, first), Some(ParamValue::Number(-10.0)));
    assert_eq!(level(&show, second), Some(ParamValue::Number(-14.0)));
    assert_eq!(level(&show, third), Some(ParamValue::Number(-24.0)));
    assert_eq!(level(&show, fourth), Some(ParamValue::Number(-34.0)));
    let mute = ParamRef::Channel(KICK, ChannelParam::Mute);
    assert_eq!(value(&show, third, mute), Some(ParamValue::Switch(false)));
    assert_eq!(level(&show, empty), None, "no fader stored: none added");
    assert_eq!(
        value(&show, third, fader(VOX)),
        value(&show, first, fader(VOX))
    );
}

/// Old show documents load unchanged: a scene head with no record of what
/// it stores (key 13) and no actions (key 14), and no cue lists (show key
/// 29) and no cue pointers, decode and encode to the same bytes, and the
/// scope stands in for the record.
#[test]
fn old_show_documents_load_unchanged() {
    let (mut show, [first, ..]) = faders_show();
    for scene in &mut show.scenes {
        scene.stored = None;
    }
    show.pointers.last = Some(first);
    show.check_scene_data().unwrap();
    let bytes = cbor::encode(&show);
    let loaded = load_show(&bytes).unwrap();
    assert_eq!(loaded, show);
    assert_eq!(cbor::encode(&loaded), bytes);
    assert!(loaded.cue_lists.is_empty());
    let head = loaded.scene(first).unwrap();
    assert_eq!(head.stored().scope, head.scope);
    assert!(head.actions.is_empty());
}

/// Finding R5: removing the next cue makes the cue that followed it next;
/// after the last cue there is none; a list that becomes empty stays
/// active with nothing next; and when the active list goes, scene numbers
/// lead again from the last scene.
#[test]
fn removing_cues_keeps_the_next_cue_true() {
    use lambda_model::{CueList, CueListId, ListCue, ListCueId};
    let (mut show, [first, second, third, fourth]) = faders_show();
    let list = CueListId(Uuid::from_u128(0x700));
    let cue = |n: u128, scene| ListCue {
        id: ListCueId(Uuid::from_u128(0x710 + n)),
        scene,
        number: String::new(),
        name: String::new(),
    };
    let cues = vec![cue(0, third), cue(1, first), cue(2, fourth)];
    let mut active = CueList {
        id: list,
        name: "Act".into(),
        cues,
    };
    show.apply(&[Edit::PutCueList(active.clone())]).unwrap();
    show.pointers = show.activate_pointers(Some(list)).unwrap();
    show.pointers = show.set_next_cue_pointers(active.cues[1].id).unwrap();

    active.cues.remove(1);
    show.apply(&[Edit::PutCueList(active.clone())]).unwrap();
    assert_eq!(
        show.pointers.cue,
        Some(active.cues[1].id),
        "the cue after it"
    );
    assert_eq!(show.pointers.next, Some(fourth));

    active.cues.remove(1);
    show.apply(&[Edit::PutCueList(active.clone())]).unwrap();
    assert_eq!(
        (show.pointers.cue, show.pointers.next),
        (None, None),
        "past the last"
    );

    active.cues.clear();
    show.apply(&[Edit::PutCueList(active.clone())]).unwrap();
    assert_eq!(show.pointers.list, Some(list), "an empty list stays active");

    show.pointers.last = Some(second);
    show.apply(&[Edit::RemoveCueList(list)]).unwrap();
    assert_eq!(
        (show.pointers.list, show.pointers.next),
        (None, Some(third))
    );
}

/// Finding R4: a scene action that toggles flips on each recall, so the
/// model refuses it, and a show that holds one loads without it.
#[test]
fn a_toggle_is_no_scene_action() {
    use lambda_model::{MidiAction, SoftKeyAction};
    let (mut show, [first, ..]) = faders_show();
    let mute = ParamRef::Channel(KICK, ChannelParam::Mute);
    let mut scene = show.scene(first).unwrap().clone();
    scene.actions = vec![SoftKeyAction::Control(MidiAction::Toggle(mute))];
    assert_eq!(
        show.apply(&[Edit::PutScene(scene.clone())]),
        Err(ModelError::SceneAction(first))
    );
    let set = SoftKeyAction::Control(MidiAction::SetTo {
        target: mute,
        value: ParamValue::Switch(true),
    });
    scene.actions.push(set);
    show.scenes[0] = scene;
    show.check_scene_data().unwrap();
    let loaded = load_show(&cbor::encode(&show)).unwrap();
    assert_eq!(loaded.scene(first).unwrap().actions, [set]);
}

/// Finding A1 (pass 7c): a scene action never sets a number (a scene
/// stores levels itself), so the model refuses one, and a show that holds
/// one loads without it and with its other actions.
#[test]
fn a_level_is_no_scene_action() {
    use lambda_model::{MidiAction, SoftKeyAction};
    let (mut show, [first, ..]) = faders_show();
    let mut scene = show.scene(first).unwrap().clone();
    let level = SoftKeyAction::Control(MidiAction::SetTo {
        target: ParamRef::Channel(KICK, ChannelParam::Fader),
        value: ParamValue::Number(0.0),
    });
    let mute = SoftKeyAction::Control(MidiAction::SetTo {
        target: ParamRef::Channel(KICK, ChannelParam::Mute),
        value: ParamValue::Switch(true),
    });
    scene.actions = vec![level];
    assert_eq!(
        show.apply(&[Edit::PutScene(scene.clone())]),
        Err(ModelError::SceneAction(first))
    );
    scene.actions = vec![level, mute];
    show.scenes[0] = scene;
    show.check_scene_data().unwrap();
    let loaded = load_show(&cbor::encode(&show)).unwrap();
    assert_eq!(loaded.scene(first).unwrap().actions, [mute]);
}

/// Finding S1: the actions of a scene are a program with one meaning. For
/// every order of up to three actions of the kinds that a scene runs
/// (mute on and off, clear solo, all to A or B, one channel's source), one
/// recall leaves a show that a second recall does not change: the last
/// action of a target wins, and each acts on the show as the earlier ones
/// left it. Before, "Mute Kick" with "Unmute Kick" flipped on each recall.
#[test]
fn a_second_recall_of_a_scene_changes_nothing() {
    use lambda_model::{MidiAction, ParamSet, SoftKeyAction, SourceSide};
    let (mut show, [first, ..]) = faders_show();
    let set = |target, value| SoftKeyAction::Control(MidiAction::SetTo { target, value });
    let kick_mute = ParamRef::Channel(KICK, ChannelParam::Mute);
    let pool = [
        set(kick_mute, ParamValue::Switch(true)),
        set(kick_mute, ParamValue::Switch(false)),
        set(
            ParamRef::Channel(VOX, ChannelParam::Source),
            ParamValue::Source(SourceSide::B),
        ),
        SoftKeyAction::ClearSolo,
        SoftKeyAction::AllSources(SourceSide::A),
        SoftKeyAction::AllSources(SourceSide::B),
    ];
    let mut programs: Vec<Vec<SoftKeyAction>> = Vec::new();
    for a in &pool {
        programs.push(vec![*a]);
        for b in &pool {
            programs.push(vec![*a, *b]);
            programs.extend(pool.iter().map(|c| vec![*a, *b, *c]));
        }
    }
    let recall = |show: &mut Show, actions: &[SoftKeyAction]| -> Vec<ParamSet> {
        let mut scene = show.scene(first).unwrap().clone();
        scene.actions = actions.to_vec();
        let sets = show.scene_action_sets(&scene);
        show.apply_sets(&sets).unwrap();
        sets
    };
    show.channels[0].mute = true;
    for program in programs {
        let mut once = show.clone();
        recall(&mut once, &program);
        let mut twice = once.clone();
        assert_eq!(recall(&mut twice, &program), [], "{program:?}");
        assert_eq!(twice, once);
    }
}

/// Finding S2: with an active cue list the next scene is the next cue's.
/// A transaction that names another next scene is refused, and a document
/// whose pointers disagree loads with them made true.
#[test]
fn the_next_scene_of_an_active_list_is_the_next_cue() {
    use lambda_model::{CueList, CueListId, ListCue, ListCueId, ScenePointers};
    let (mut show, [first, second, ..]) = faders_show();
    let list = CueListId(Uuid::from_u128(0x720));
    let cue = ListCueId(Uuid::from_u128(0x721));
    let cues = vec![ListCue {
        id: cue,
        scene: first,
        number: String::new(),
        name: String::new(),
    }];
    show.apply(&[Edit::PutCueList(CueList {
        id: list,
        name: "Act".into(),
        cues,
    })])
    .unwrap();
    show.pointers = show.activate_pointers(Some(list)).unwrap();
    let wrong = ScenePointers {
        next: Some(second),
        ..show.pointers
    };
    assert_eq!(
        show.apply(&[Edit::SetScenePointers(wrong)]),
        Err(ModelError::CuePointers)
    );
    show.pointers = wrong;
    show.check_scene_data().unwrap();
    let loaded = load_show(&cbor::encode(&show)).unwrap();
    assert_eq!(loaded.pointers.next, Some(first));
    assert_eq!(loaded.pointers.cue, Some(cue));
}

/// Finding K3 (b): a scene action never turns on a live switch that only a
/// holder may keep on (talkback, the generator, solo in place), so no scene
/// leaves one on with nobody to turn it off; a mute, a solo and a cue bus's
/// Dim and Mono stay actions.
#[test]
fn a_live_switch_is_no_scene_action() {
    use lambda_model::{CueId, CueParam, MidiAction, SoftKeyAction, StripRef, TalkbackParam};
    let on = |target| {
        SoftKeyAction::Control(MidiAction::SetTo {
            target,
            value: ParamValue::Switch(true),
        })
    };
    assert!(!lambda_model::scene_can_run(&on(ParamRef::Talkback(
        TalkbackParam::On
    ))));
    let generator = ParamRef::Generator(lambda_model::GeneratorParam::On);
    assert!(!lambda_model::scene_can_run(&on(generator)));
    for cue in CueId::ALL {
        let sip = ParamRef::cue_param(cue, CueParam::SoloInPlace);
        assert!(!lambda_model::scene_can_run(&on(sip)));
        // Finding D3: Dim and Mono of both cue buses stay actions.
        for param in [CueParam::Dim, CueParam::Mono] {
            assert!(lambda_model::scene_can_run(&on(ParamRef::cue_param(
                cue, param
            ))));
        }
    }
    assert!(lambda_model::scene_can_run(&on(ParamRef::Channel(
        KICK,
        ChannelParam::Mute
    ))));
    let solo = SoftKeyAction::Control(MidiAction::SetTo {
        target: ParamRef::solo(CueId::A, StripRef::Channel(KICK)),
        value: ParamValue::Solo(lambda_model::Solo::Pfl),
    });
    assert!(lambda_model::scene_can_run(&solo));
}
