//! The strip input and send rules: bus trim, polarity, delay, pre-fader
//! point and follow pan, and the stereo mode and width of a channel.

use lambda_model::cbor;
use lambda_model::{
    Bus, BusId, BusParam, BusPreset, BusProfile, Channel, ChannelId, ChannelParam, ClockSource,
    Edit, GroupSet, ModelError, ObjectRef, ParamGroup, ParamRef, ParamSet, ParamValue,
    PreFaderPoint, Ramp, RecallScope, SampleRate, SceneId, ScopeRule, Show, ShowId, StereoMode,
    StripSet, Width,
};

struct Strips {
    show: Show,
    mono: ChannelId,
    stereo: ChannelId,
    mono_bus: BusId,
    stereo_bus: BusId,
}

fn strips() -> Strips {
    let mut show = Show::new(
        ShowId::generate(),
        "Inputs",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let channel = |width| Channel::new(ChannelId::generate(), "ch", width);
    let bus = |width| Bus::new(BusId::generate(), BusPreset::Aux, width, BusProfile::In32);
    show.channels = vec![channel(Width::Mono), channel(Width::Stereo)];
    show.buses = vec![bus(Width::Mono), bus(Width::Stereo)];
    show.validate().expect("a valid show");
    Strips {
        mono: show.channels[0].id,
        stereo: show.channels[1].id,
        mono_bus: show.buses[0].id,
        stereo_bus: show.buses[1].id,
        show,
    }
}

fn set(target: ParamRef, value: ParamValue) -> ParamSet {
    ParamSet {
        target,
        value,
        ramp: None,
    }
}

/// The new parameters accept their ranges, and a stereo-only parameter is
/// refused on a mono strip, as `InvertRight` is.
#[test]
fn new_parameters_validate_and_stereo_ones_need_a_stereo_strip() {
    let Strips {
        mut show,
        mono,
        stereo,
        mono_bus,
        stereo_bus,
    } = strips();
    let number = ParamValue::Number;
    let valid = [
        set(ParamRef::Bus(mono_bus, BusParam::Trim), number(-24.0)),
        set(
            ParamRef::Bus(mono_bus, BusParam::InvertLeft),
            ParamValue::Switch(true),
        ),
        set(ParamRef::Bus(mono_bus, BusParam::Delay), number(680.0)),
        set(
            ParamRef::Bus(stereo_bus, BusParam::InvertRight),
            ParamValue::Switch(true),
        ),
        set(
            ParamRef::Bus(stereo_bus, BusParam::FollowPan),
            ParamValue::Switch(false),
        ),
        set(
            ParamRef::Channel(stereo, ChannelParam::StereoMode),
            number(5.0),
        ),
        set(
            ParamRef::Channel(stereo, ChannelParam::StereoWidth),
            number(0.0),
        ),
    ];
    show.apply_sets(&valid).expect("valid sets");
    assert_eq!(show.channels[1].stereo_mode, StereoMode::MidSide);
    assert!(!show.buses[1].follow_pan);
    show.validate().expect("still valid");

    for target in [
        ParamRef::Channel(mono, ChannelParam::StereoMode),
        ParamRef::Channel(mono, ChannelParam::StereoWidth),
        ParamRef::Bus(mono_bus, BusParam::InvertRight),
        ParamRef::Bus(mono_bus, BusParam::FollowPan),
    ] {
        assert_eq!(show.param(&target), Err(ModelError::NoSuchParam(target)));
    }
    for (target, value) in [
        (ParamRef::Bus(mono_bus, BusParam::Delay), 680.5),
        (ParamRef::Bus(mono_bus, BusParam::Trim), 24.5),
        (ParamRef::Channel(stereo, ChannelParam::StereoWidth), 101.0),
        (ParamRef::Channel(stereo, ChannelParam::StereoMode), 6.0),
        (ParamRef::Channel(stereo, ChannelParam::StereoMode), 2.5),
    ] {
        assert_eq!(
            show.check_set(&set(target, number(value))),
            Err(ModelError::OutOfRange { target, value })
        );
    }
    // The mode is a whole number and does not ramp.
    let ramped = ParamSet {
        ramp: Ramp::from_ms(10),
        ..set(
            ParamRef::Channel(stereo, ChannelParam::StereoMode),
            number(1.0),
        )
    };
    assert!(matches!(
        show.check_set(&ramped),
        Err(ModelError::RampNotAllowed(_))
    ));

    // A mono strip that holds a stereo-only value is invalid.
    let mut broken = show.clone();
    broken.channels[0].stereo_width = 50.0;
    assert_eq!(
        broken.validate(),
        Err(ModelError::NoSuchParam(ParamRef::Channel(
            mono,
            ChannelParam::StereoWidth
        )))
    );
    let mut broken = show.clone();
    broken.buses[0].follow_pan = false;
    assert_eq!(
        broken.validate(),
        Err(ModelError::NoSuchParam(ParamRef::Bus(
            mono_bus,
            BusParam::FollowPan
        )))
    );
}

/// Bus trim, polarity and delay and the stereo values are in the Input
/// group; follow pan is in the Sends group. A scene stores and recalls them.
#[test]
fn new_parameters_store_and_recall_in_a_scene() {
    let Strips {
        mut show,
        stereo,
        stereo_bus,
        ..
    } = strips();
    let input = [
        ParamRef::Bus(stereo_bus, BusParam::Trim),
        ParamRef::Bus(stereo_bus, BusParam::InvertRight),
        ParamRef::Bus(stereo_bus, BusParam::Delay),
        ParamRef::Channel(stereo, ChannelParam::StereoMode),
        ParamRef::Channel(stereo, ChannelParam::StereoWidth),
    ];
    for target in input {
        assert_eq!(target.group(), Some(ParamGroup::Input), "{target:?}");
    }
    let follow = ParamRef::Bus(stereo_bus, BusParam::FollowPan);
    assert_eq!(follow.group(), Some(ParamGroup::Sends));

    show.channels[1].stereo_mode = StereoMode::RightLeft;
    show.channels[1].stereo_width = 40.0;
    let bus = &mut show.buses[1];
    bus.trim_db = 4.5;
    bus.invert = [true, true];
    bus.delay_ms = 340.0;
    bus.follow_pan = false;
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::Input)
            .with(ParamGroup::Sends),
    }]);
    let scene = show
        .capture_scene(SceneId::generate(), 1, "A", Ramp::ZERO, scope)
        .unwrap();
    let stored = show.clone();
    let body = show.scene_content(&scene).unwrap();
    for target in input.into_iter().chain([follow]) {
        assert!(
            body.values.iter().any(|setting| setting.target == target),
            "{target:?} is stored"
        );
    }

    let mut later = show.clone();
    later.channels[1].reset_stereo_values();
    later.buses[1] = Bus {
        sends: later.buses[1].sends.clone(),
        ..Bus::new(stereo_bus, BusPreset::Aux, Width::Stereo, BusProfile::In32)
    };
    later.apply(&[Edit::PutScene(scene.clone())]).unwrap();
    let plan = later.plan_recall(&scene, &body);
    later.apply_sets(&plan.start).unwrap();
    later.apply_sets(&plan.end).unwrap();
    assert_eq!(later.channels[1], stored.channels[1]);
    assert_eq!(later.buses[1], stored.buses[1]);
}

/// The reset of the stereo-only values makes a channel valid as mono.
#[test]
fn reset_stereo_values_clears_every_stereo_only_value() {
    let Strips { mut show, .. } = strips();
    let channel = &mut show.channels[1];
    channel.invert = [true, true];
    channel.stereo_mode = StereoMode::LeftLeft;
    channel.stereo_width = 0.0;
    channel.reset_stereo_values();
    assert_eq!(channel.invert, [true, false], "left polarity stays");
    assert_eq!(channel.stereo_mode, StereoMode::LeftRight);
    assert_eq!(channel.stereo_width.to_bits(), 100.0_f32.to_bits());
    channel.width = Width::Mono;
    show.validate().expect("a valid mono channel");
}

/// `SetPreFaderPoint` sets the point of an existing bus only.
#[test]
fn the_pre_fader_point_is_an_edit() {
    let Strips {
        mut show, mono_bus, ..
    } = strips();
    show.apply(&[Edit::SetPreFaderPoint {
        bus: mono_bus,
        point: PreFaderPoint::BeforeInserts,
    }])
    .unwrap();
    assert_eq!(show.buses[0].pre_point, PreFaderPoint::BeforeInserts);
    let missing = BusId::generate();
    assert_eq!(
        show.apply(&[Edit::SetPreFaderPoint {
            bus: missing,
            point: PreFaderPoint::AfterInserts,
        }]),
        Err(ModelError::NotFound(ObjectRef::Bus(missing)))
    );
}

/// A strip without the new keys (as written before they existed) loads
/// with their defaults, and a strip at its defaults is written without them.
#[test]
fn documents_without_the_new_keys_load_with_the_defaults() {
    let Strips { mut show, .. } = strips();
    let old_channel = cbor::encode(&show.channels[1]);
    let old_bus = cbor::encode(&show.buses[1]);
    assert_eq!(old_channel[0], 0xa0 + 14, "channel keys 0 to 13");
    assert_eq!(old_bus[0], 0xa0 + 12, "bus keys 0 to 11");
    let channel: Channel = cbor::decode(&old_channel).unwrap();
    assert_eq!(channel.stereo_mode, StereoMode::LeftRight);
    assert_eq!(channel.stereo_width.to_bits(), 100.0_f32.to_bits());
    let bus: Bus = cbor::decode(&old_bus).unwrap();
    assert_eq!(bus.pre_point, PreFaderPoint::AfterInserts);
    assert!(bus.follow_pan);
    assert_eq!(
        (bus.trim_db, bus.invert, bus.delay_ms),
        (0.0, [false; 2], 0.0)
    );

    show.buses[1].follow_pan = false;
    show.buses[1].delay_ms = 12.0;
    show.channels[1].stereo_width = 25.0;
    let back = lambda_model::load_show(&cbor::encode(&show)).unwrap();
    assert_eq!(back, show);
}

/// A channel's preamp model values are parameters by stage ID, in the
/// Input scene group: they take their ranges (a choice a whole number),
/// refuse an unknown ID, are absent from the document at their defaults,
/// and round-trip once set.
#[test]
fn preamp_model_values_are_input_parameters_by_stage_id() {
    let Strips { mut show, mono, .. } = strips();
    let preamp = |id| ParamRef::Preamp(mono, lambda_model::ParamId(id));
    let number = ParamValue::Number;
    assert_eq!(preamp(1).group(), Some(ParamGroup::Input));
    assert!(
        show.strip_params(lambda_model::StripRef::Channel(mono))
            .contains(&preamp(10))
    );
    assert!(!show.channels[0].preamp_model_on());
    let empty = cbor::encode(&show.channels[0]);
    assert_eq!(empty[0], 0xa0 + 14, "key 38 is absent while empty");

    for refused in [
        set(preamp(1), number(4.0)),
        set(preamp(1), number(1.5)),
        set(preamp(3), number(31.0)),
        set(preamp(11), number(0.0)),
    ] {
        assert!(show.check_set(&refused).is_err(), "{refused:?}");
    }
    show.apply_sets(&[set(preamp(1), number(2.0)), set(preamp(3), number(18.0))])
        .expect("valid values");
    assert!(show.channels[0].preamp_model_on());
    assert_eq!(show.param(&preamp(3)).unwrap().0, number(18.0));
    let back = lambda_model::load_show(&cbor::encode(&show)).unwrap();
    assert_eq!(back, show);

    show.channels[0]
        .preamp
        .0
        .insert(lambda_model::ParamId(11), 1.0);
    assert!(matches!(
        show.validate(),
        Err(ModelError::NoSuchParam(ParamRef::Preamp(_, _)))
    ));
}
