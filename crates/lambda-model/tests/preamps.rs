//! Remote preamps: the show object, its edits, the document and scenes.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Edit, IoChannel, LevelChange, ModelError, ObjectRef, Preamp, PreampId, PreampTarget,
    PreampValue, PreampValues, Ramp, RecallScope, SceneId, Show, Starter, load_show,
};
use minicbor::data::Type;
use uuid::Uuid;

use example::*;

const STAGE_1: PreampId = PreampId(Uuid::from_u128(0xa1));
const CHORUS: SceneId = SceneId(Uuid::from_u128(0x42));

/// Input 3 of a Tunnel endpoint that no backend of this test knows.
fn stage_input() -> PreampTarget {
    PreampTarget::Tunnel {
        endpoint: [7; 16],
        input: 2,
    }
}

fn preamp(id: PreampId, target: PreampTarget) -> Preamp {
    Preamp {
        id,
        target,
        values: PreampValues::default(),
        link: Vec::new(),
    }
}

fn set(value: PreampValue) -> Edit {
    Edit::SetPreamp {
        preamp: STAGE_1,
        value,
    }
}

/// The top-level map keys of an encoded show or other map.
fn show_keys(bytes: &[u8]) -> Vec<u64> {
    let mut d = minicbor::Decoder::new(bytes);
    let len = d.map().unwrap().unwrap();
    (0..len)
        .map(|_| {
            let key = d.u64().unwrap();
            d.skip().unwrap();
            key
        })
        .collect()
}

/// A preamp is added, set and removed by edits; its removal takes its
/// values out of every scene. At most one preamp names a target, and a
/// value outside the model's range is refused.
#[test]
fn preamps_are_added_set_and_removed_one_per_target() {
    let mut show = example_show();
    show.apply(&[Edit::AddPreamp(preamp(STAGE_1, stage_input()))])
        .unwrap();
    show.apply(&[
        set(PreampValue::Gain(42.0)),
        set(PreampValue::Pad(false)),
        set(PreampValue::Phantom(true)),
        set(PreampValue::HighPass(Some(80.0))),
    ])
    .unwrap();
    let values = show.preamp(STAGE_1).unwrap().values;
    assert_eq!(
        values,
        PreampValues {
            gain_db: 42.0,
            pad: false,
            phantom: true,
            high_pass_hz: Some(80.0),
        }
    );
    assert_eq!(show.preamp_for(&stage_input()).map(|p| p.id), Some(STAGE_1));

    let twin = preamp(PreampId(Uuid::from_u128(0xa2)), stage_input());
    assert_eq!(
        show.apply(&[Edit::AddPreamp(twin)]),
        Err(ModelError::PreampTarget(PreampId(Uuid::from_u128(0xa2))))
    );
    assert_eq!(
        show.apply(&[set(PreampValue::Gain(120.0))]),
        Err(ModelError::PreampRange(STAGE_1))
    );

    let scene = show
        .capture_scene(CHORUS, 5, "Chorus", Ramp::ZERO, RecallScope::everything())
        .unwrap();
    assert_eq!(scene.counts.preamps, 1);
    show.apply(&[Edit::PutScene(scene.clone())]).unwrap();
    show.apply(&[Edit::RemovePreamp(STAGE_1)]).unwrap();
    assert!(show.preamps.is_empty());
    // The body keeps the value; a recall skips a preamp that went.
    let body = show.scene_content(&scene).unwrap();
    assert_eq!(show.plan_preamp_recall(&scene, &body), []);
    assert_eq!(
        show.apply(&[set(PreampValue::Pad(true))]),
        Err(ModelError::NotFound(ObjectRef::Preamp(STAGE_1)))
    );
}

/// A show and a scene without preamps write no preamp key, so a document
/// from before preamps loads unchanged and encodes to the same bytes. A
/// preamp for a target that no backend knows loads and keeps its values:
/// the model never drops or refuses it.
#[test]
fn old_documents_load_unchanged_and_an_unknown_target_is_kept() {
    let show = example_show();
    let bytes = cbor::encode(&show);
    assert!(!show_keys(&bytes).contains(&43));
    let loaded = load_show(&bytes).unwrap();
    assert_eq!(loaded, show);
    assert_eq!(cbor::encode(&loaded), bytes);
    let scene = cbor::encode(&show.scenes[0]);
    assert_eq!(
        minicbor::Decoder::new(&scene).datatype().unwrap(),
        Type::Map
    );
    assert!(!show_keys(&scene).contains(&8));

    let mut with_preamp = show;
    let mut unknown = preamp(STAGE_1, stage_input());
    unknown.values.gain_db = 75.5;
    with_preamp
        .apply(&[Edit::AddPreamp(unknown.clone())])
        .unwrap();
    let bytes = cbor::encode(&with_preamp);
    assert!(show_keys(&bytes).contains(&43));
    let loaded = load_show(&bytes).unwrap();
    assert_eq!(loaded.preamps, vec![unknown]);
}

/// Decision 10: a scene stores gain and pad. A new show's recall safes
/// keep preamps safe, so a recall moves neither; with the safe off it
/// moves both. Phantom power and the high-pass filter never move.
#[test]
fn a_recall_moves_gain_and_pad_only_without_the_safe_and_never_phantom() {
    let mut show = Show::new(
        lambda_model::ShowId::generate(),
        "Preamps",
        lambda_model::SampleRate::Hz48000,
        lambda_model::ClockSource::Tunnel,
    );
    show.apply(&Starter::Empty.edits(0, 0).unwrap()).unwrap();
    assert!(show.safes.holds_preamps());
    show.apply(&[
        Edit::AddPreamp(preamp(STAGE_1, stage_input())),
        set(PreampValue::Gain(30.0)),
        set(PreampValue::Pad(false)),
        set(PreampValue::Phantom(true)),
    ])
    .unwrap();
    let scene = show
        .capture_scene(CHORUS, 1, "Chorus", Ramp::ZERO, RecallScope::everything())
        .unwrap();
    show.apply(&[
        Edit::PutScene(scene.clone()),
        set(PreampValue::Gain(50.0)),
        set(PreampValue::Pad(true)),
        set(PreampValue::Phantom(false)),
        set(PreampValue::HighPass(Some(100.0))),
    ])
    .unwrap();

    let body = show.scene_content(&scene).unwrap();
    assert_eq!(show.plan_preamp_recall(&scene, &body), []);

    show.apply(&[Edit::SetSafes(RecallScope::default())])
        .unwrap();
    let recall = show.plan_preamp_recall(&scene, &body);
    assert_eq!(
        recall,
        [set(PreampValue::Gain(30.0)), set(PreampValue::Pad(false))]
    );
    show.apply(&recall).unwrap();
    assert_eq!(
        show.preamp(STAGE_1).unwrap().values,
        PreampValues {
            gain_db: 30.0,
            pad: false,
            phantom: false,
            high_pass_hz: Some(100.0),
        }
    );
}

/// Review of plan F1, finding 2: the order that keeps a level change
/// safe. Less gain or the pad in lowers the level; more gain or the pad
/// out raises it; the same value, the high-pass filter and phantom power
/// do neither.
#[test]
fn each_value_lowers_raises_or_keeps_the_level() {
    let from = PreampValues {
        gain_db: 40.0,
        pad: false,
        phantom: false,
        high_pass_hz: None,
    };
    let padded = PreampValues { pad: true, ..from };
    for (value, at, change) in [
        (PreampValue::Gain(20.0), from, LevelChange::Lowers),
        (PreampValue::Gain(50.0), from, LevelChange::Raises),
        (PreampValue::Gain(40.0), from, LevelChange::Keeps),
        (PreampValue::Pad(true), from, LevelChange::Lowers),
        (PreampValue::Pad(false), padded, LevelChange::Raises),
        (PreampValue::Pad(false), from, LevelChange::Keeps),
        (PreampValue::Phantom(true), from, LevelChange::Keeps),
        (PreampValue::HighPass(Some(80.0)), from, LevelChange::Keeps),
    ] {
        assert_eq!(value.level_change(&at), change, "{value:?} from {at:?}");
    }
}

const SPARE: PreampId = PreampId(Uuid::from_u128(0xa3));

/// Input `input` of box `device` behind the driver `ah-dt`.
fn driver_input(device: &str, input: u16) -> PreampTarget {
    PreampTarget::Driver {
        driver: "ah-dt".into(),
        device: device.into(),
        input,
    }
}

fn link(preamp: PreampId, inputs: &[u16]) -> Edit {
    Edit::SetPreampLink {
        preamp,
        link: inputs.iter().copied().map(IoChannel).collect(),
    }
}

/// A driver target names a package, a device ID and an input. One preamp
/// per target holds for it too; a driver name that is not a package name
/// or a device ID over 128 bytes is refused.
#[test]
fn a_driver_target_is_one_per_input_with_a_valid_name() {
    let mut show = example_show();
    show.apply(&[Edit::AddPreamp(preamp(STAGE_1, driver_input("DT-1", 0)))])
        .unwrap();
    assert_eq!(
        show.apply(&[Edit::AddPreamp(preamp(SPARE, driver_input("DT-1", 0)))]),
        Err(ModelError::PreampTarget(SPARE))
    );
    show.apply(&[Edit::AddPreamp(preamp(SPARE, driver_input("DT-1", 1)))])
        .unwrap();
    for target in [
        PreampTarget::Driver {
            driver: "AH DT".into(),
            device: "DT-1".into(),
            input: 2,
        },
        PreampTarget::Driver {
            driver: "a".repeat(33),
            device: "DT-1".into(),
            input: 2,
        },
        driver_input("", 2),
        driver_input(&"x".repeat(129), 2),
    ] {
        let id = PreampId(Uuid::from_u128(0xa9));
        assert_eq!(
            show.apply(&[Edit::AddPreamp(preamp(id, target.clone()))]),
            Err(ModelError::PreampDriver(id)),
            "{target:?}"
        );
    }
}

/// The link: only a driver preamp has one; an engine input is in at most
/// one link, once; an edit sets the whole list, and an empty list clears it.
#[test]
fn a_link_belongs_to_a_driver_preamp_and_takes_an_input_once() {
    let mut show = example_show();
    show.apply(&[
        Edit::AddPreamp(preamp(STAGE_1, driver_input("DT-1", 0))),
        Edit::AddPreamp(preamp(SPARE, driver_input("DT-1", 1))),
        Edit::AddPreamp(preamp(PreampId(Uuid::from_u128(0xa4)), stage_input())),
    ])
    .unwrap();
    show.apply(&[link(STAGE_1, &[4, 5])]).unwrap();
    assert_eq!(
        show.preamp(STAGE_1).unwrap().link,
        [IoChannel(4), IoChannel(5)]
    );
    assert_eq!(
        show.apply(&[link(SPARE, &[5])]),
        Err(ModelError::LinkTaken(IoChannel(5)))
    );
    assert_eq!(
        show.apply(&[link(SPARE, &[6, 6])]),
        Err(ModelError::PreampLink(SPARE))
    );
    let long: Vec<u16> = (10..27).collect();
    assert_eq!(
        show.apply(&[link(SPARE, &long)]),
        Err(ModelError::PreampLink(SPARE))
    );
    let tunnel = PreampId(Uuid::from_u128(0xa4));
    assert_eq!(
        show.apply(&[link(tunnel, &[7])]),
        Err(ModelError::PreampLink(tunnel))
    );
    show.apply(&[link(STAGE_1, &[]), link(SPARE, &[5])])
        .unwrap();
    assert!(show.preamp(STAGE_1).unwrap().link.is_empty());
}

/// The move to a spare box keeps the preamp's ID, values, link and scene
/// values. It is refused onto a target that another preamp names, and a
/// linked preamp cannot move to a target that is not a driver's.
#[test]
fn a_move_keeps_the_preamp_and_is_refused_onto_a_used_target() {
    let mut show = example_show();
    show.apply(&[
        Edit::AddPreamp(preamp(STAGE_1, driver_input("DT-1", 3))),
        set(PreampValue::Gain(42.0)),
        set(PreampValue::Pad(false)),
        link(STAGE_1, &[4]),
        Edit::AddPreamp(preamp(SPARE, driver_input("DT-2", 0))),
    ])
    .unwrap();
    let scene = show
        .capture_scene(CHORUS, 5, "Chorus", Ramp::ZERO, RecallScope::everything())
        .unwrap();
    show.apply(&[Edit::PutScene(scene)]).unwrap();
    let before = show.preamp(STAGE_1).unwrap().clone();

    let moved = |target| Edit::MovePreamp {
        preamp: STAGE_1,
        target,
    };
    assert_eq!(
        show.apply(&[moved(driver_input("DT-2", 0))]),
        Err(ModelError::PreampTarget(SPARE))
    );
    assert_eq!(
        show.apply(&[moved(stage_input())]),
        Err(ModelError::PreampLink(STAGE_1))
    );
    show.apply(&[moved(driver_input("DT-2", 3))]).unwrap();
    let after = show.preamp(STAGE_1).unwrap();
    assert_eq!(after.target, driver_input("DT-2", 3));
    assert_eq!((after.values, &after.link), (before.values, &before.link));
    let setting = show
        .scene_content(show.scene(CHORUS).unwrap())
        .unwrap()
        .preamps[0];
    assert_eq!(
        (setting.preamp, setting.gain_db, setting.pad),
        (STAGE_1, 42.0, false)
    );
}

/// A preamp with no link writes no key 3, so a show from before links
/// encodes to the same bytes; a driver preamp with a link round-trips.
#[test]
fn a_preamp_without_a_link_encodes_as_before() {
    let plain = preamp(STAGE_1, stage_input());
    let bytes = cbor::encode(&plain);
    assert_eq!(show_keys(&bytes), [0, 1, 2]);
    let mut linked = preamp(SPARE, driver_input("DT-1", 0));
    linked.link = vec![IoChannel(4)];
    let bytes = cbor::encode(&linked);
    assert_eq!(show_keys(&bytes), [0, 1, 2, 3]);
    assert_eq!(cbor::decode::<Preamp>(&bytes).unwrap(), linked);
}
