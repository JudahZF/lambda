//! Soft keys: their edits, the limit, the fit of each action to its
//! target, the purge when an object goes, and the document.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    BusParam, ChannelParam, Colour, CueParam, Dca, DcaId, Edit, GroupRef, LayerItem, MAX_SOFT_KEYS,
    MidiAction, ModelError, MuteGroup, MuteGroupId, ObjectRef, ParamRef, ParamValue, SceneStep,
    SendParam, Show, SoftKey, SoftKeyAction, SoftKeyId, SourceSide, StripRef, load_show,
};
use uuid::Uuid;

use example::*;

const DRUMS: DcaId = DcaId(Uuid::from_u128(0x91));
const BAND: MuteGroupId = MuteGroupId(Uuid::from_u128(0x93));

/// The example show with a drums DCA (Kick) and a band mute group (Keys).
fn show() -> Show {
    let mut show = example_show();
    let mut drums = Dca::new(DRUMS, "Drums");
    drums.members = vec![StripRef::Channel(KICK)];
    let mut band = MuteGroup::new(BAND, "Band");
    band.members = vec![StripRef::Channel(KEYS)];
    show.apply(&[
        Edit::AddDca { dca: drums, at: 0 },
        Edit::AddMuteGroup { group: band, at: 0 },
    ])
    .unwrap();
    show
}

fn key(n: u128, action: SoftKeyAction) -> SoftKey {
    SoftKey {
        id: SoftKeyId(Uuid::from_u128(0x1000 + n)),
        label: String::new(),
        colour: None,
        action,
    }
}

fn put(key: SoftKey, at: u32) -> Edit {
    Edit::PutSoftKey { key, at }
}

fn ids(show: &Show) -> Vec<SoftKeyId> {
    show.soft_keys.iter().map(|key| key.id).collect()
}

/// Put adds a key at its position, or replaces the key with the same ID
/// and moves it there; Move and Remove act by ID. A missing key and a
/// position past the end are errors.
#[test]
fn soft_key_edits_put_replace_move_and_remove() {
    let mut show = show();
    let a = key(1, SoftKeyAction::ClearSolo);
    let b = key(2, SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)));
    let c = key(3, SoftKeyAction::AllSources(SourceSide::B));
    show.apply(&[put(a.clone(), 0), put(b.clone(), 0), put(c.clone(), 2)])
        .unwrap();
    assert_eq!(ids(&show), [b.id, a.id, c.id]);

    let renamed = SoftKey {
        label: "Clear".into(),
        colour: Some(Colour {
            r: 0xff,
            g: 0,
            b: 0,
        }),
        ..a.clone()
    };
    show.apply(&[put(renamed.clone(), 2)]).unwrap();
    assert_eq!(ids(&show), [b.id, c.id, a.id], "one key per ID");
    assert_eq!(show.soft_keys[2], renamed);

    show.apply(&[Edit::MoveSoftKey { key: a.id, to: 0 }])
        .unwrap();
    assert_eq!(ids(&show), [a.id, b.id, c.id]);
    show.apply(&[Edit::RemoveSoftKey(b.id)]).unwrap();
    assert_eq!(ids(&show), [a.id, c.id]);

    assert_eq!(
        show.apply(&[Edit::RemoveSoftKey(b.id)]),
        Err(ModelError::NotFound(ObjectRef::SoftKey(b.id)))
    );
    assert_eq!(
        show.apply(&[put(b, 3)]),
        Err(ModelError::Position { index: 3, len: 2 })
    );
}

/// A show holds 24 keys at most, each with its own ID.
#[test]
fn a_show_holds_at_most_24_soft_keys_with_unique_ids() {
    let mut show = show();
    let count = u128::try_from(MAX_SOFT_KEYS).unwrap();
    show.soft_keys = (0..count)
        .map(|n| key(n, SoftKeyAction::ClearSolo))
        .collect();
    assert_eq!(show.validate(), Ok(()));
    show.soft_keys.push(key(count, SoftKeyAction::ClearSolo));
    assert_eq!(show.validate(), Err(ModelError::TooManySoftKeys(25)));

    show.soft_keys.truncate(2);
    show.soft_keys[1].id = show.soft_keys[0].id;
    assert_eq!(
        show.validate(),
        Err(ModelError::DuplicateId(ObjectRef::SoftKey(
            show.soft_keys[0].id
        )))
    );
}

/// Every action of the brief fits a target in the show. A target that is
/// gone names the key and the target; an action that does not fit (a
/// toggle of a number, a value that the target does not take, a range,
/// which a press has no data for) names the key.
#[test]
fn each_action_fits_a_target_that_exists() {
    let show = show();
    let toggle = |target| SoftKeyAction::Control(MidiAction::Toggle(target));
    let fits = [
        toggle(ParamRef::MuteGroup(BAND)),
        toggle(ParamRef::DcaMute(DRUMS)),
        toggle(ParamRef::Channel(KICK, ChannelParam::Mute)),
        toggle(ParamRef::Bus(MON, BusParam::Mute)),
        toggle(ParamRef::FxBypass(COMP)),
        toggle(ParamRef::Send {
            from: StripRef::Channel(KICK),
            to: MAIN,
            param: SendParam::On,
        }),
        toggle(ParamRef::Cue(CueParam::Dim)),
        toggle(ParamRef::Cue(CueParam::Mono)),
        SoftKeyAction::Control(MidiAction::SetTo {
            target: ParamRef::Channel(VOX, ChannelParam::Source),
            value: ParamValue::Source(SourceSide::B),
        }),
        SoftKeyAction::Control(MidiAction::SetTo {
            target: ParamRef::Channel(VOX, ChannelParam::Fader),
            value: ParamValue::Number(f32::NEG_INFINITY),
        }),
        SoftKeyAction::Control(MidiAction::RecallScene(VERSE)),
        SoftKeyAction::Control(MidiAction::Scene(SceneStep::Undo)),
        SoftKeyAction::ClearSolo,
        SoftKeyAction::Mix(LayerItem::Bus(MON)),
        SoftKeyAction::Mix(LayerItem::Channel(VOX)),
        SoftKeyAction::Mix(LayerItem::Dca(DRUMS)),
        SoftKeyAction::Mix(LayerItem::MuteGroup(BAND)),
        SoftKeyAction::Spill(DRUMS),
        SoftKeyAction::AllSources(SourceSide::A),
    ];
    let check = |action| {
        let mut show = show.clone();
        let key = key(1, action);
        let id = key.id;
        show.soft_keys.push(key);
        (show.validate(), id)
    };
    for action in fits {
        assert_eq!(check(action).0, Ok(()), "{action:?}");
    }

    let missing_group = MuteGroupId(Uuid::from_u128(0x99));
    let missing_dca = DcaId(Uuid::from_u128(0x98));
    let gone = [
        (
            toggle(ParamRef::MuteGroup(missing_group)),
            ObjectRef::MuteGroup(missing_group),
        ),
        (
            SoftKeyAction::Spill(missing_dca),
            ObjectRef::Dca(missing_dca),
        ),
        (
            SoftKeyAction::Mix(LayerItem::Dca(missing_dca)),
            ObjectRef::Dca(missing_dca),
        ),
    ];
    for (action, to) in gone {
        let (result, id) = check(action);
        let from = ObjectRef::SoftKey(id);
        assert_eq!(result, Err(ModelError::Dangling { from, to }), "{action:?}");
    }

    let fader = ParamRef::Channel(KICK, ChannelParam::Fader);
    let misfits = [
        toggle(fader),
        SoftKeyAction::Control(MidiAction::SetTo {
            target: ParamRef::MuteGroup(BAND),
            value: ParamValue::Number(1.0),
        }),
        SoftKeyAction::Control(MidiAction::SetParam {
            target: fader,
            min: -80.0,
            max: 10.0,
        }),
        // Kick is mono: it has no right polarity.
        toggle(ParamRef::Channel(KICK, ChannelParam::InvertRight)),
    ];
    for action in misfits {
        let (result, id) = check(action);
        assert_eq!(result, Err(ModelError::SoftKeyAction(id)), "{action:?}");
    }
}

/// Removing a mute group, a scene, a strip or a DCA removes the keys that
/// name it, also through the strip's FX and sends; the other keys stay in
/// their order.
#[test]
fn removing_an_object_removes_the_keys_that_name_it() {
    let mut show = show();
    let toggle = |target| SoftKeyAction::Control(MidiAction::Toggle(target));
    let keys = [
        key(1, toggle(ParamRef::MuteGroup(BAND))),
        key(2, SoftKeyAction::Control(MidiAction::RecallScene(VERSE))),
        key(3, toggle(ParamRef::Channel(KICK, ChannelParam::Mute))),
        key(4, toggle(ParamRef::FxBypass(COMP))),
        key(
            5,
            toggle(ParamRef::Send {
                from: StripRef::Channel(VOX),
                to: VERB,
                param: SendParam::On,
            }),
        ),
        key(6, SoftKeyAction::Mix(LayerItem::Bus(VERB))),
        key(7, SoftKeyAction::Spill(DRUMS)),
        key(8, toggle(ParamRef::DcaMute(DRUMS))),
        key(9, SoftKeyAction::ClearSolo),
        key(10, SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go))),
        key(11, SoftKeyAction::AllSources(SourceSide::B)),
    ];
    let edits: Vec<Edit> = (0..)
        .zip(keys.iter().cloned())
        .map(|(at, k)| put(k, at))
        .collect();
    show.apply(&edits).unwrap();
    assert_eq!(show.soft_keys.len(), keys.len());
    let left = |show: &Show| -> Vec<u128> {
        ids(show)
            .into_iter()
            .map(|id| id.0.as_u128() - 0x1000)
            .collect()
    };

    show.apply(&[Edit::RemoveGroup(GroupRef::Mute(BAND))])
        .unwrap();
    assert_eq!(left(&show), [2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    show.scenes[0].locked = false;
    show.apply(&[Edit::RemoveScene(VERSE)]).unwrap();
    assert_eq!(left(&show), [3, 4, 5, 6, 7, 8, 9, 10, 11]);
    // Kick holds the compressor.
    assert_eq!(show.fx_owner(COMP), Some(StripRef::Channel(KICK)));
    show.apply(&[Edit::RemoveChannel(KICK)]).unwrap();
    assert_eq!(left(&show), [5, 6, 7, 8, 9, 10, 11]);
    show.apply(&[Edit::RemoveBus(VERB)]).unwrap();
    assert_eq!(left(&show), [7, 8, 9, 10, 11]);
    show.apply(&[Edit::RemoveGroup(GroupRef::Dca(DRUMS))])
        .unwrap();
    assert_eq!(left(&show), [9, 10, 11]);
}

/// A show with no soft key writes no key 20, so older documents load
/// unchanged; a show with keys round trips.
#[test]
fn documents_leave_out_an_empty_soft_key_list() {
    let plain = example_show();
    assert!(plain.soft_keys.is_empty());
    // map(18): keys 0 to 16 and the scene data.
    assert_eq!(cbor::encode(&plain)[0], 0xb2);
    assert_eq!(load_show(&cbor::encode(&plain)), Ok(plain));

    let mut show = example_show();
    show.soft_keys = vec![
        SoftKey {
            label: "Band".into(),
            colour: Some(Colour {
                r: 0x20,
                g: 0x40,
                b: 0x60,
            }),
            ..key(1, SoftKeyAction::Mix(LayerItem::Bus(MON)))
        },
        key(2, SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go))),
    ];
    show.validate().unwrap();
    let bytes = cbor::encode(&show);
    // map(19): keys 0 to 16, key 20 and the scene data.
    assert_eq!(bytes[0], 0xb3);
    assert_eq!(load_show(&bytes), Ok(show));
}
