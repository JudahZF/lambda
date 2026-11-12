//! Side-chain keys (`FxInstance::key`, `Edit::SetKey`): the edit, the
//! validation rules, the purge of a removed key strip and the encoding.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    BusSend, DirectTap, Edit, FxId, FxInstance, FxKind, InsertSlot, KeySource, ModelError,
    ObjectRef, PresetFx, StripRef, Tap, Width, load_show,
};
use minicbor::data::Type;
use uuid::Uuid;

use example::*;

#[allow(clippy::unnecessary_wraps, reason = "the edit takes an option")]
fn key(strip: StripRef, tap: DirectTap) -> Option<KeySource> {
    Some(KeySource { strip, tap })
}

fn set_key(fx: FxId, key: Option<KeySource>) -> Edit {
    Edit::SetKey { fx, key }
}

/// Applies `edits` to the example show, expects `error`, and checks that
/// the show did not change.
fn refused(edits: &[Edit], error: ModelError) {
    let mut show = example_show();
    let before = show.clone();
    assert_eq!(show.apply(edits), Err(error));
    assert_eq!(show, before, "a refused edit leaves the show unchanged");
}

/// The edit sets and clears a key, and both round trip in a document.
#[test]
fn set_key_sets_and_clears_the_key() {
    let mut show = example_show();
    let kick = StripRef::Channel(KICK);
    show.apply(&[set_key(
        COMP,
        key(StripRef::Bus(VERB), DirectTap::PostFader),
    )])
    .unwrap();
    assert_eq!(
        show.fx(COMP).unwrap().key,
        key(StripRef::Bus(VERB), DirectTap::PostFader)
    );
    // The own strip before its inserts comes before the instance.
    show.apply(&[set_key(COMP, key(kick, DirectTap::PreInsert))])
        .unwrap();
    assert_eq!(load_show(&cbor::encode(&show)).unwrap(), show);
    show.apply(&[set_key(COMP, None)]).unwrap();
    assert_eq!(show.fx(COMP).unwrap().key, None);
    assert_eq!(load_show(&cbor::encode(&show)).unwrap(), show);
}

/// A document written before keys existed has no key 6: an instance
/// without a key encodes as before and loads with no key.
#[test]
fn an_instance_without_a_key_has_no_key_six() {
    let fx = FxInstance::new(FxId(Uuid::from_u128(9)), FxKind::Gate, Width::Mono);
    let bytes = cbor::encode(&fx);
    let mut decoder = minicbor::Decoder::new(&bytes);
    assert_eq!(decoder.datatype().unwrap(), Type::Map);
    assert_eq!(decoder.map().unwrap(), Some(5), "keys 0 to 4");
    let back: FxInstance = minicbor::decode(&bytes).unwrap();
    assert_eq!(back.key, None);
}

/// Each rule names the instance at fault: the kind takes no key, the strip
/// does not exist, and every cycle shape.
#[test]
fn validation_refuses_keys_that_break_the_rules() {
    let kick = StripRef::Channel(KICK);
    refused(
        &[set_key(EQ, key(kick, DirectTap::PreFader))],
        ModelError::KeyKind(EQ),
    );
    let missing = StripRef::Channel(lambda_model::ChannelId(Uuid::from_u128(0x99)));
    refused(
        &[set_key(COMP, key(missing, DirectTap::PreFader))],
        ModelError::Dangling {
            from: ObjectRef::Fx(COMP),
            to: missing.into(),
        },
    );
    let unknown = FxId(Uuid::from_u128(0x98));
    refused(
        &[set_key(unknown, None)],
        ModelError::NotFound(ObjectRef::Fx(unknown)),
    );

    // Own strip after its inserts.
    for tap in [DirectTap::PreFader, DirectTap::PostFader] {
        refused(&[set_key(COMP, key(kick, tap))], ModelError::KeyCycle(COMP));
    }

    // Channel to channel: Kick's compressor keys from Keys, so a gate on
    // Keys cannot key from Kick.
    let gate = FxInstance::new(FxId(Uuid::from_u128(0x97)), FxKind::Gate, Width::Stereo);
    refused(
        &[
            Edit::CreateFx {
                fx: gate.clone(),
                slot: InsertSlot {
                    strip: StripRef::Channel(KEYS),
                    index: 0,
                },
            },
            set_key(gate.id, key(kick, DirectTap::PreInsert)),
        ],
        ModelError::KeyCycle(COMP),
    );

    // Through a bus send: Kick sends to Main, so Kick cannot key from Main.
    refused(
        &[set_key(COMP, key(StripRef::Bus(MAIN), DirectTap::PreFader))],
        ModelError::KeyCycle(COMP),
    );
    // A send can close the cycle too: Kick may key from the reverb return,
    // until Kick sends to it.
    let from_verb = set_key(COMP, key(StripRef::Bus(VERB), DirectTap::PostFader));
    example_show()
        .apply(std::slice::from_ref(&from_verb))
        .unwrap();
    refused(
        &[
            from_verb,
            Edit::AddSend {
                from: kick,
                send: BusSend::new(VERB, Tap::PostFader),
            },
        ],
        ModelError::KeyCycle(COMP),
    );
}

/// A removed key strip clears the key and keeps the instance.
#[test]
fn removing_the_key_strip_clears_the_key() {
    let mut show = example_show();
    assert!(show.fx(COMP).unwrap().key.is_some());
    show.apply(&[Edit::RemoveChannel(KEYS)]).unwrap();
    assert_eq!(show.fx(COMP).unwrap().key, None);
    assert_eq!(show.fx_owner(COMP), Some(StripRef::Channel(KICK)));
}

/// A key is structure: a preset does not hold it, and an instance made from
/// a preset has none.
#[test]
fn a_preset_does_not_hold_the_key() {
    let show = example_show();
    let comp = show.fx(COMP).unwrap();
    assert!(comp.key.is_some());
    // Only the key differs: the preset keeps every value.
    assert_eq!(
        PresetFx::of(comp).instance(COMP, Width::Mono),
        FxInstance {
            key: None,
            ..comp.clone()
        }
    );
}
