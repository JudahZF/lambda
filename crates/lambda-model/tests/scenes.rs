//! Scene notes, the scene lock and the scene pointers.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Edit, ModelError, ObjectRef, Ramp, RecallScope, Scene, SceneId, ScenePointers, Show, load_show,
};
use uuid::Uuid;

use example::*;

/// A second scene of the example show, number 5.
const CHORUS: SceneId = SceneId(Uuid::from_u128(0x42));

fn with_chorus() -> Show {
    let mut show = example_show();
    let chorus = Scene::capture(
        &show,
        CHORUS,
        5,
        "Chorus",
        Ramp::ZERO,
        RecallScope::everything(),
    );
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
    // map(6): keys 0 to 5 only.
    assert_eq!(cbor::encode(&scene)[0], 0xa6);
    // map(17): keys 0 to 16 only.
    assert_eq!(cbor::encode(&show)[0], 0xb1);

    let noted = Scene {
        notes: "Band in, lights to blue.".into(),
        locked: true,
        ..scene
    };
    assert_eq!(cbor::encode(&noted)[0], 0xa8);
    show.apply(&[
        Edit::PutScene(noted),
        Edit::SetScenePointers(ScenePointers {
            last: Some(VERSE),
            next: Some(CHORUS),
            undo: true,
        }),
    ])
    .unwrap();
    let bytes = cbor::encode(&show);
    assert_eq!(bytes[0], 0xb2);
    assert_eq!(load_show(&bytes), Ok(show));
}

/// A locked scene keeps its scope and its values, and stays in the show.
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
    let before = show.clone();

    let mut values = locked.values.clone();
    assert!(values.pop().is_some());
    let refused = [
        Edit::PutScene(Scene {
            values,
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
        let scene = Scene::capture(&show, *id, number, "", Ramp::ZERO, RecallScope::default());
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
