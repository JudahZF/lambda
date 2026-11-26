//! The signal generator and talkback: their edits, parameters, ranges and
//! destinations, and the rule that scenes never hold them.

#![allow(clippy::float_cmp, reason = "the tests check exact stored values")]

#[path = "support/example.rs"]
mod example;

use lambda_model::{
    CueId, Edit, GeneratorKind, GeneratorParam, IoChannel, ModelError, ObjectRef, ParamRef,
    ParamSet, ParamValue, Ramp, RecallScope, Setting, Show, Signal, TalkbackParam,
};

use example::*;

fn set(target: ParamRef, value: ParamValue) -> ParamSet {
    ParamSet {
        target,
        value,
        ramp: None,
    }
}

const GEN_ON: ParamRef = ParamRef::Generator(GeneratorParam::On);
const TALK_ON: ParamRef = ParamRef::Talkback(TalkbackParam::On);

/// The example show with the generator into Mon and Main, and talkback
/// from input 5 into Mon.
fn signals() -> Show {
    let mut show = example_show();
    show.apply(&[
        Edit::SetSignalBus {
            signal: Signal::Generator,
            bus: MON,
            on: true,
        },
        Edit::SetSignalBus {
            signal: Signal::Generator,
            bus: MAIN,
            on: true,
        },
        Edit::SetSignalBus {
            signal: Signal::Talkback,
            bus: MON,
            on: true,
        },
        Edit::SetTalkbackInput(Some(IoChannel(5))),
    ])
    .unwrap();
    show
}

/// The edits set the destinations (each once), the input and the dim
/// option; a destination must be a bus of the show.
#[test]
fn edits_set_destinations_input_and_dim() {
    let mut show = signals();
    assert_eq!(show.generator.buses, [MON, MAIN]);
    assert_eq!(show.talkback.buses, [MON]);
    assert_eq!(show.talkback.input, Some(IoChannel(5)));
    assert!(show.talkback.dim_cue);

    let again = Edit::SetSignalBus {
        signal: Signal::Generator,
        bus: MON,
        on: true,
    };
    show.apply(&[again, Edit::SetTalkbackDim(false)]).unwrap();
    assert_eq!(show.generator.buses, [MON, MAIN]);
    assert!(!show.talkback.dim_cue);
    show.apply(&[Edit::SetSignalBus {
        signal: Signal::Generator,
        bus: MON,
        on: false,
    }])
    .unwrap();
    assert_eq!(show.generator.buses, [MAIN]);

    let missing = lambda_model::BusId(uuid::Uuid::from_u128(0x99));
    assert_eq!(
        show.apply(&[Edit::SetSignalBus {
            signal: Signal::Talkback,
            bus: missing,
            on: true,
        }]),
        Err(ModelError::NotFound(ObjectRef::Bus(missing)))
    );
}

/// Validation names the signal and the bus of a missing or repeated
/// destination in a document.
#[test]
fn validation_checks_the_destinations() {
    let mut show = signals();
    let missing = lambda_model::BusId(uuid::Uuid::from_u128(0x99));
    show.talkback.buses.push(missing);
    assert_eq!(
        show.validate(),
        Err(ModelError::SignalBus {
            signal: Signal::Talkback,
            bus: missing,
        })
    );
    let mut show = signals();
    show.generator.buses.push(MAIN);
    assert_eq!(
        show.validate(),
        Err(ModelError::DuplicateSignalBus {
            signal: Signal::Generator,
            bus: MAIN,
        })
    );
    let mut show = signals();
    show.generator.level_db = 0.0;
    assert!(matches!(
        show.validate(),
        Err(ModelError::OutOfRange { .. })
    ));
}

/// Removing a bus removes it from both destination sets.
#[test]
fn removing_a_bus_removes_it_from_both_sets() {
    let mut show = signals();
    show.apply(&[Edit::RemoveBus(MON)]).unwrap();
    assert_eq!(show.generator.buses, [MAIN]);
    assert!(show.talkback.buses.is_empty());
}

/// The parameters take their ranges: the level stops at −18 dBFS, the
/// kind is a whole code 0 to 2, the frequency is 20 Hz to 20 kHz and may
/// ramp, a switch may not.
#[test]
fn parameters_have_their_ranges() {
    let mut show = signals();
    show.apply_sets(&[
        set(GEN_ON, ParamValue::Switch(true)),
        set(
            ParamRef::Generator(GeneratorParam::Kind),
            ParamValue::Number(2.0),
        ),
        set(
            ParamRef::Generator(GeneratorParam::Level),
            ParamValue::Number(-18.0),
        ),
        set(
            ParamRef::Talkback(TalkbackParam::Level),
            ParamValue::Number(f32::NEG_INFINITY),
        ),
        ParamSet {
            target: ParamRef::Generator(GeneratorParam::Frequency),
            value: ParamValue::Number(440.0),
            ramp: Ramp::from_ms(200),
        },
    ])
    .unwrap();
    assert!(show.generator.on);
    assert_eq!(show.generator.kind, GeneratorKind::Pink);
    assert_eq!(show.generator.level_db, -18.0);
    assert_eq!(show.generator.freq_hz, 440.0);
    assert_eq!(show.talkback.level_db, f32::NEG_INFINITY);

    let refused = [
        (ParamRef::Generator(GeneratorParam::Level), -17.0),
        (ParamRef::Generator(GeneratorParam::Kind), 3.0),
        (ParamRef::Generator(GeneratorParam::Kind), 0.5),
        (ParamRef::Generator(GeneratorParam::Frequency), 20_001.0),
        (ParamRef::Talkback(TalkbackParam::Level), 10.5),
    ];
    for (target, value) in refused {
        assert_eq!(
            show.apply_sets(&[set(target, ParamValue::Number(value))]),
            Err(ModelError::OutOfRange { target, value }),
            "{target:?}"
        );
    }
    let ramped_switch = ParamSet {
        target: TALK_ON,
        value: ParamValue::Switch(true),
        ramp: Ramp::from_ms(10),
    };
    assert_eq!(
        show.apply_sets(&[ramped_switch]),
        Err(ModelError::RampNotAllowed(TALK_ON))
    );
}

/// Dim acts while the Dim switch is on, or while talkback is on with its
/// dim option set, on the cue bus of the client that talks only.
#[test]
fn dim_acts_for_the_switch_or_for_talkback() {
    let mut show = signals();
    assert!(!show.acting_dim(CueId::A, CueId::A));
    show.apply_sets(&[set(TALK_ON, ParamValue::Switch(true))])
        .unwrap();
    assert!(show.acting_dim(CueId::A, CueId::A));
    assert!(
        !show.acting_dim(CueId::A, CueId::B),
        "the talker is on Cue B"
    );
    assert!(show.acting_dim(CueId::B, CueId::B));
    show.apply(&[Edit::SetTalkbackDim(false)]).unwrap();
    assert!(!show.acting_dim(CueId::A, CueId::A));
    show.cue.dim = true;
    assert!(show.acting_dim(CueId::A, CueId::B));
}

/// A scene never stores or recalls the generator or talkback: a capture of
/// everything holds neither, a scene that stores one is not valid, and the
/// recall of a full scene leaves both on switches as they are.
#[test]
fn scenes_never_hold_the_signals() {
    let mut show = signals();
    show.apply_sets(&[
        set(GEN_ON, ParamValue::Switch(true)),
        set(TALK_ON, ParamValue::Switch(true)),
    ])
    .unwrap();
    let captured = show.capture(&RecallScope::everything());
    assert!(!captured.iter().any(|setting| matches!(
        setting.target,
        ParamRef::Generator(_) | ParamRef::Talkback(_)
    )));
    for target in [GEN_ON, TALK_ON] {
        assert_eq!(target.group(), None);
    }

    let mut stored = show.clone();
    stored.scenes[0].scope = RecallScope::everything();
    let mut body = stored.scene_content(&stored.scenes[0]).unwrap();
    body.values.push(Setting {
        target: GEN_ON,
        value: ParamValue::Switch(true),
    });
    (stored.scenes[0].body, stored.scenes[0].counts) = body.write(&mut stored.scene_data).unwrap();
    assert_eq!(
        stored.check_scene_data(),
        Err(ModelError::NotSceneParam {
            scene: VERSE,
            target: GEN_ON,
        })
    );

    let mut scene = show.scenes[0].clone();
    scene.scope = RecallScope::everything();
    let body = lambda_model::SceneContent {
        values: captured,
        ..lambda_model::SceneContent::default()
    };
    let plan = show.plan_recall(&scene, &body);
    assert!(
        (plan.start.iter().chain(&plan.end))
            .all(|set| !matches!(set.target, ParamRef::Generator(_) | ParamRef::Talkback(_)))
    );
}
