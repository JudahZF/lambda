//! Scene notes, the scene lock and the scene pointers.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Edit, ModelError, ObjectRef, ParamGroup, Ramp, RecallScope, Scene, SceneId, ScenePointers,
    Show, load_show,
};
use uuid::Uuid;

use example::*;

/// A second scene of the example show, number 5.
const CHORUS: SceneId = SceneId(Uuid::from_u128(0x42));

fn with_chorus() -> Show {
    let mut show = example_show();
    let chorus = show
        .capture_scene(CHORUS, 5, "Chorus", Ramp::ZERO, RecallScope::everything())
        .unwrap();
    show.apply(&[Edit::PutScene(chorus)]).unwrap();
    show
}

/// Notes and the lock are left out of a scene at their defaults, and the
/// pointers are left out of a show, so documents written before they
/// existed load unchanged. Set, each round-trips.
#[test]
fn notes_lock_and_pointers_round_trip_and_are_left_out_at_their_defaults() {
    let mut show = with_chorus();
    let scene = show.scene(CHORUS).unwrap().clone();
    // map(8): keys 0 to 4, the body, the counts and what it stores.
    assert_eq!(cbor::encode(&scene)[0], 0xa8);
    // map(18): keys 0 to 16 and the scene data only.
    assert_eq!(cbor::encode(&show)[0], 0xb2);

    let noted = Scene {
        notes: "Band in, lights to blue.".into(),
        locked: true,
        ..scene
    };
    assert_eq!(cbor::encode(&noted)[0], 0xaa);
    show.apply(&[
        Edit::PutScene(noted),
        Edit::SetScenePointers(ScenePointers {
            last: Some(VERSE),
            next: Some(CHORUS),
            undo: true,
            ..ScenePointers::default()
        }),
    ])
    .unwrap();
    let bytes = cbor::encode(&show);
    assert_eq!(bytes[0], 0xb3);
    assert_eq!(load_show(&bytes), Ok(show));
}

/// A scope written before the Names and Membership groups (7 bits: every
/// group then was 127) decodes as the scope of a new scene, without them,
/// and encodes to the same bytes. A bit past Membership is refused.
#[test]
fn an_old_scope_decodes_unchanged_without_names_or_membership() {
    // [[[0], 127]]: one rule, every strip, the 7 old groups.
    let old = [0x81, 0x82, 0x81, 0x00, 0x18, 0x7f];
    let scope: RecallScope = cbor::decode(&old).unwrap();
    assert_eq!(scope, RecallScope::everything());
    assert_eq!(cbor::encode(&scope), old);
    for group in [ParamGroup::Names, ParamGroup::Membership] {
        assert!(!scope.0[0].groups.contains(group));
    }
    // 512: bit 9.
    let past = [0x81, 0x82, 0x81, 0x00, 0x19, 0x02, 0x00];
    assert!(cbor::decode::<RecallScope>(&past).is_err());
}

/// A locked scene keeps its scope and its body, and stays in the show.
/// Its name, number, ramp, notes and lock change, and each refusal leaves
/// the show unchanged.
#[test]
fn a_locked_scene_refuses_value_scope_and_removal_changes_only() {
    let mut show = example_show();
    let locked = Scene {
        locked: true,
        ..show.scene(VERSE).unwrap().clone()
    };
    show.apply(&[Edit::PutScene(locked.clone())]).unwrap();

    let mut body = show.scene_content(&locked).unwrap();
    assert!(body.values.pop().is_some());
    let (body, counts) = body.write(&mut show.scene_data).unwrap();
    let before = show.clone();
    let refused = [
        Edit::PutScene(Scene {
            body,
            counts,
            ..locked.clone()
        }),
        Edit::PutScene(Scene {
            scope: RecallScope::default(),
            ..locked.clone()
        }),
        Edit::RemoveScene(VERSE),
    ];
    for edit in refused {
        assert_eq!(
            show.apply(std::slice::from_ref(&edit)),
            Err(ModelError::SceneLocked(VERSE)),
            "{edit:?}"
        );
        assert_eq!(show, before);
    }

    let renamed = Scene {
        name: "Verse 2".into(),
        number: 9,
        ramp: Ramp::from_ms(2_000).unwrap(),
        notes: "Slower.".into(),
        ..locked.clone()
    };
    show.apply(&[Edit::PutScene(renamed.clone())]).unwrap();
    assert_eq!(show.scene(VERSE).unwrap(), &renamed);

    // Unlocked, it changes and goes as any scene.
    let unlocked = Scene {
        locked: false,
        ..renamed
    };
    show.apply(&[Edit::PutScene(unlocked)]).unwrap();
    show.apply(&[Edit::RemoveScene(VERSE)]).unwrap();
    assert!(show.scenes.is_empty());
}

/// Removing a scene clears each pointer to it and keeps the other one.
/// A pointer to a scene that does not exist does not validate.
#[test]
fn removing_a_scene_clears_the_pointers_to_it() {
    let mut show = with_chorus();
    show.apply(&[Edit::SetScenePointers(ScenePointers {
        last: Some(VERSE),
        next: Some(CHORUS),
        undo: false,
        ..ScenePointers::default()
    })])
    .unwrap();
    show.apply(&[Edit::RemoveScene(CHORUS)]).unwrap();
    assert_eq!(show.pointers.last, Some(VERSE));
    assert_eq!(show.pointers.next, None);
    show.apply(&[Edit::RemoveScene(VERSE)]).unwrap();
    assert_eq!(show.pointers, ScenePointers::default());

    let missing = SceneId(Uuid::from_u128(0x4f));
    let before = show.clone();
    assert_eq!(
        show.apply(&[Edit::SetScenePointers(ScenePointers {
            last: None,
            next: Some(missing),
            undo: false,
            ..ScenePointers::default()
        })]),
        Err(ModelError::NotFound(ObjectRef::Scene(missing)))
    );
    assert_eq!(show, before);
}

/// "After" and "before" follow the scene numbers, not the list order, and
/// skip gaps. From none they start at an end; past an end there is none.
#[test]
fn scene_after_and_before_follow_numbers_with_gaps_and_ends() {
    let mut show = example_show();
    let ids: Vec<SceneId> = (0..3).map(|n| SceneId(Uuid::from_u128(0x60 + n))).collect();
    show.scenes.clear();
    // List order 30, 10, 20: numbers decide.
    for (id, number) in ids.iter().zip([30, 10, 20]) {
        let scene = show
            .capture_scene(*id, number, "", Ramp::ZERO, RecallScope::default())
            .unwrap();
        show.scenes.push(scene);
    }
    let (thirty, ten, twenty) = (ids[0], ids[1], ids[2]);
    assert_eq!(show.scene_after(None), Some(ten));
    assert_eq!(show.scene_after(Some(ten)), Some(twenty));
    assert_eq!(show.scene_after(Some(twenty)), Some(thirty));
    assert_eq!(show.scene_after(Some(thirty)), None);
    assert_eq!(show.scene_before(None), Some(thirty));
    assert_eq!(show.scene_before(Some(twenty)), Some(ten));
    assert_eq!(show.scene_before(Some(ten)), None);

    show.scenes.clear();
    assert_eq!(show.scene_after(None), None);
    assert_eq!(show.scene_before(None), None);
}
