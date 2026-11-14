//! Remote preamps: the show object, its edits, the document and scenes.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Edit, LevelChange, ModelError, ObjectRef, Preamp, PreampId, PreampTarget, PreampValue,
    PreampValues, Ramp, RecallScope, Scene, SceneId, Show, Starter, load_show,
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
    }
}

fn set(value: PreampValue) -> Edit {
    Edit::SetPreamp {
        preamp: STAGE_1,
        value,
    }
}

/// The top-level map keys of an encoded show.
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

    let scene = Scene::capture(
        &show,
        CHORUS,
        5,
        "Chorus",
        Ramp::ZERO,
        RecallScope::everything(),
    );
    assert_eq!(scene.preamps.len(), 1);
    show.apply(&[Edit::PutScene(scene)]).unwrap();
    show.apply(&[Edit::RemovePreamp(STAGE_1)]).unwrap();
    assert!(show.preamps.is_empty());
    assert!(show.scene(CHORUS).unwrap().preamps.is_empty());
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
    let scene = Scene::capture(
        &show,
        CHORUS,
        1,
        "Chorus",
        Ramp::ZERO,
        RecallScope::everything(),
    );
    show.apply(&[
        Edit::PutScene(scene.clone()),
        set(PreampValue::Gain(50.0)),
        set(PreampValue::Pad(true)),
        set(PreampValue::Phantom(false)),
        set(PreampValue::HighPass(Some(100.0))),
    ])
    .unwrap();

    assert_eq!(show.plan_preamp_recall(&scene), []);

    show.apply(&[Edit::SetSafes(RecallScope::default())])
        .unwrap();
    let recall = show.plan_preamp_recall(&scene);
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
