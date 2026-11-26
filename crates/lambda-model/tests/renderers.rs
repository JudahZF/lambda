//! Object renderers: the show's list, a channel's object, and the
//! position parameters that an object gives a channel (plan E2).

#![allow(clippy::float_cmp, reason = "the tests check exact stored values")]

#[path = "support/example.rs"]
mod example;

use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU16;

use lambda_model::{
    BusFormat, ChannelObject, ChannelParam, Edit, MidiAction, MidiBinding, MidiChannel,
    MidiMessage, MidiPattern, ModelError, ObjectRef, ParamRef, ParamSet, ParamValue, Ramp,
    RecallScope, Renderer, RendererId, RendererProtocol, Scene, SceneContent, SceneId, Setting,
    Show, StripRef, U7, cbor,
};
use uuid::Uuid;

use example::*;

const ROOM: RendererId = RendererId(Uuid::from_u128(0xe1));
const HALL: RendererId = RendererId(Uuid::from_u128(0xe2));
const OBJECTS: SceneId = SceneId(Uuid::from_u128(0xe3));

fn renderer(id: RendererId, name: &str) -> Renderer {
    Renderer {
        id,
        name: name.into(),
        protocol: RendererProtocol::AdmOsc,
        address: IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)),
        port: NonZeroU16::new(lambda_model::ADM_OSC_PORT).unwrap(),
    }
}

fn object(renderer: RendererId, number: u16) -> ChannelObject {
    ChannelObject::new(renderer, NonZeroU16::new(number).unwrap())
}

fn place(channel: lambda_model::ChannelId, object: Option<ChannelObject>) -> Edit {
    Edit::SetChannelObject { channel, object }
}

fn number(target: ParamRef, value: f32) -> ParamSet {
    ParamSet {
        target,
        value: ParamValue::Number(value),
        ramp: None,
    }
}

/// A show before renderers keeps its bytes: no show key 64 and no channel
/// key 37. A show with renderers and objects round-trips.
#[test]
fn an_old_show_document_loads_unchanged() {
    let show = example_show();
    let bytes = cbor::encode(&show);
    let loaded: Show = lambda_model::load_show(&bytes).unwrap();
    assert_eq!(loaded, show);
    assert_eq!(cbor::encode(&loaded), bytes, "no new key appears");

    let mut placed = show;
    placed
        .apply(&[
            Edit::AddRenderer(renderer(ROOM, "Room")),
            place(KICK, Some(object(ROOM, 1))),
        ])
        .unwrap();
    let bytes = cbor::encode(&placed);
    assert_eq!(lambda_model::load_show(&bytes).unwrap(), placed);
}

/// Renderers are added, changed and removed by edits. Two channels cannot
/// name one object of a renderer, but can name the same number on two
/// renderers. A channel cannot name a renderer that does not exist.
#[test]
fn edits_keep_one_channel_per_object() {
    let mut show = example_show();
    show.apply(&[
        Edit::AddRenderer(renderer(ROOM, "Room")),
        Edit::AddRenderer(renderer(HALL, "Hall")),
        place(KICK, Some(object(ROOM, 1))),
        place(VOX, Some(object(HALL, 1))),
    ])
    .unwrap();
    assert_eq!(
        show.apply(&[place(VOX, Some(object(ROOM, 1)))]),
        Err(ModelError::ObjectTaken {
            renderer: ROOM,
            number: 1,
        })
    );
    let gone = RendererId(Uuid::from_u128(0xee));
    assert_eq!(
        show.apply(&[place(KEYS, Some(object(gone, 3)))]),
        Err(ModelError::Dangling {
            from: ObjectRef::Channel(KEYS),
            to: ObjectRef::Renderer(gone),
        })
    );
    assert_eq!(
        show.apply(&[Edit::AddRenderer(renderer(ROOM, "Again"))]),
        Err(ModelError::DuplicateId(ObjectRef::Renderer(ROOM)))
    );

    let mut moved = renderer(ROOM, "Front of house");
    moved.port = NonZeroU16::new(9100).unwrap();
    show.apply(&[Edit::SetRenderer(moved.clone())]).unwrap();
    assert_eq!(show.renderer(ROOM).unwrap(), &moved);
    assert_eq!(show.channel(KICK).unwrap().object, Some(object(ROOM, 1)));
    assert_eq!(
        show.apply(&[Edit::SetRenderer(renderer(gone, "None"))]),
        Err(ModelError::NotFound(ObjectRef::Renderer(gone)))
    );

    // Removal clears the objects of its channels; others stay.
    show.apply(&[Edit::RemoveRenderer(ROOM)]).unwrap();
    assert!(show.renderers.iter().all(|r| r.id != ROOM));
    assert_eq!(show.channel(KICK).unwrap().object, None);
    assert_eq!(show.channel(VOX).unwrap().object, Some(object(HALL, 1)));
    show.apply(&[place(VOX, None)]).unwrap();
    assert_eq!(show.channel(VOX).unwrap().object, None);
}

/// An object gives a channel the position parameters with no surround
/// send, and the distance (0 to 1). They are in the Pan group, so scenes
/// store them. When the object goes, the parameters and every reference
/// to them go (a scene body keeps them; a recall skips them); the channel
/// keeps its position values.
#[test]
fn an_object_gives_the_position_parameters() {
    let mut show = example_show();
    let azimuth = ParamRef::Channel(KICK, ChannelParam::Azimuth);
    let distance = ParamRef::Channel(KICK, ChannelParam::Distance);
    assert!(!show.has_position(show.channel(KICK).unwrap()));
    assert!(show.param(&azimuth).is_err());
    assert!(show.param(&distance).is_err());

    show.apply(&[
        Edit::AddRenderer(renderer(ROOM, "Room")),
        place(KICK, Some(object(ROOM, 4))),
    ])
    .unwrap();
    let params = show.strip_params(lambda_model::StripRef::Channel(KICK));
    for param in lambda_model::POSITION_PARAMS
        .into_iter()
        .chain([ChannelParam::Distance])
    {
        assert!(
            params.contains(&ParamRef::Channel(KICK, param)),
            "{param:?}"
        );
    }
    assert_eq!(show.param(&distance).unwrap().0, ParamValue::Number(1.0));
    show.apply_sets(&[number(azimuth, -45.0), number(distance, 0.25)])
        .unwrap();
    assert_eq!(show.channel(KICK).unwrap().position.azimuth, -45.0);
    assert_eq!(show.channel(KICK).unwrap().object.unwrap().distance, 0.25);
    assert!(show.apply_sets(&[number(distance, 1.5)]).is_err());
    assert_eq!(
        ParamRef::Channel(KICK, ChannelParam::Distance).group(),
        Some(lambda_model::ParamGroup::Pan)
    );

    let scene = show
        .capture_scene(OBJECTS, 7, "Objects", Ramp::ZERO, RecallScope::everything())
        .unwrap();
    let mut body = show.scene_content(&scene).unwrap();
    assert!(body.values.iter().any(|s| s.target == distance));
    assert!(body.values.iter().any(|s| s.target == azimuth));
    show.apply(&[Edit::PutScene(scene.clone())]).unwrap();

    // Clearing the object takes the parameters; a recall skips their
    // stored values.
    show.apply(&[place(KICK, None)]).unwrap();
    assert!(show.param(&azimuth).is_err());
    body.values
        .retain(|s| s.target == distance || s.target == azimuth);
    assert_eq!(
        show.plan_recall(&scene, &body),
        lambda_model::RecallPlan::default()
    );
    assert_eq!(show.channel(KICK).unwrap().position.azimuth, -45.0);
}

/// The ways a channel's position parameters go away. Each edit succeeds
/// and takes every MIDI binding to them in the same transaction; a scene
/// body keeps its value and a recall skips it; the channel keeps its
/// position values.
#[test]
fn every_way_that_positions_go_takes_their_references() {
    let azimuth = ParamRef::Channel(KICK, ChannelParam::Azimuth);
    // KICK sends to MAIN, made 5.1, or names an object of ROOM.
    let surround = || {
        let mut show = example_show();
        // The 5.1 patch would overlap the other outputs.
        show.patch.outputs.clear();
        show.apply(&[Edit::SetBusFormat {
            bus: MAIN,
            format: BusFormat::Surround51,
        }])
        .unwrap();
        show
    };
    let placed = || {
        let mut show = example_show();
        show.apply(&[
            Edit::AddRenderer(renderer(ROOM, "Room")),
            place(KICK, Some(object(ROOM, 1))),
        ])
        .unwrap();
        show
    };
    let ways = [
        (
            "remove the send",
            surround(),
            Edit::RemoveSend {
                from: StripRef::Channel(KICK),
                to: MAIN,
            },
        ),
        ("delete the bus", surround(), Edit::RemoveBus(MAIN)),
        (
            "change the bus format",
            surround(),
            Edit::SetBusFormat {
                bus: MAIN,
                format: BusFormat::Stereo,
            },
        ),
        ("clear the object", placed(), place(KICK, None)),
        ("remove the renderer", placed(), Edit::RemoveRenderer(ROOM)),
    ];
    for (way, mut show, edit) in ways {
        show.apply_sets(&[number(azimuth, 90.0)]).unwrap();
        let body = SceneContent {
            values: vec![Setting {
                target: azimuth,
                value: ParamValue::Number(10.0),
            }],
            ..SceneContent::default()
        };
        let reference = body.write(&mut show.scene_data).unwrap();
        let scene = Scene::new(
            OBJECTS,
            7,
            "Wide",
            Ramp::ZERO,
            RecallScope::everything(),
            reference,
        );
        let binding = MidiBinding {
            pattern: MidiPattern {
                channel: MidiChannel::new(0).unwrap(),
                message: MidiMessage::ControlChange(U7::new(30).unwrap()),
            },
            action: MidiAction::SetParam {
                target: azimuth,
                min: -180.0,
                max: 180.0,
            },
        };
        let mut midi = show.midi.clone();
        midi.0.push(binding);
        show.apply(&[Edit::PutScene(scene.clone()), Edit::SetMidiMap(midi)])
            .unwrap();

        show.apply(&[edit]).unwrap_or_else(|e| panic!("{way}: {e}"));
        assert!(show.param(&azimuth).is_err(), "{way}: no position");
        let plan = show.plan_recall(&scene, &body);
        assert!(
            plan.start.is_empty(),
            "{way}: a recall skips the scene value"
        );
        assert!(
            (show.midi.0.iter()).all(|b| b.action.target() != Some(azimuth)),
            "{way}: the MIDI binding goes"
        );
        assert_eq!(
            show.channel(KICK).unwrap().position.azimuth,
            90.0,
            "{way}: the channel keeps its value"
        );
        show.validate().unwrap();
    }
}
