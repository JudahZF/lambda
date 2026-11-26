//! A disabled FX instance (`FxInstance::disabled`, `Edit::SetFxDisabled`),
//! FX scope rules (`StripSet::Fx`) in scene scopes and recall safes, and
//! `Edit::UpdateFxInScenes`.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    Channel, ChannelId, ChannelParam, ChannelTemplate, Edit, FxId, FxInstance, FxKind, GroupSet,
    ModelError, ObjectRef, ParamGroup, ParamRef, ParamSet, ParamValue, PluginParamId, PresetFx,
    Ramp, RecallScope, SceneId, ScopeRule, Show, StripRef, StripSet, TemplateFx, TemplateId, Width,
    load_show,
};
use uuid::Uuid;

use example::*;

/// A second scene, number 2, that stores only the fader and mute of Vox.
const VOX_ONLY: SceneId = SceneId(Uuid::from_u128(0x42));

fn fx_rule(fx: FxId, groups: GroupSet) -> ScopeRule {
    ScopeRule {
        strips: StripSet::Fx(fx),
        groups,
    }
}

fn vox_fader_scope() -> RecallScope {
    RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![StripRef::Channel(VOX)]),
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }])
}

/// The example show with a second scene that holds no FX values.
fn with_vox_scene() -> Show {
    let mut show = example_show();
    let scene = show
        .capture_scene(VOX_ONLY, 2, "Vox", Ramp::ZERO, vox_fader_scope())
        .unwrap();
    show.apply(&[Edit::PutScene(scene)]).unwrap();
    show
}

fn set(target: ParamRef, value: ParamValue) -> ParamSet {
    ParamSet {
        target,
        value,
        ramp: None,
    }
}

/// The settings of `scene` that belong to `fx`.
fn fx_values(show: &Show, scene: SceneId, fx: FxId) -> Vec<(ParamRef, ParamValue)> {
    (stored(show, scene).into_iter())
        .filter(|setting| setting.target.fx() == Some(fx))
        .map(|setting| (setting.target, setting.value))
        .collect()
}

/// An instance written before the flag existed has no key 7 and loads
/// enabled; the flag is left out while false. Set, it round-trips in an
/// instance, a template position, a preset and a whole show.
#[test]
fn disabled_is_left_out_while_false_and_round_trips() {
    let fx = FxInstance::new(FxId(Uuid::from_u128(9)), FxKind::Gate, Width::Mono);
    let bytes = cbor::encode(&fx);
    assert_eq!(bytes[0], 0xa5, "map(5): keys 0 to 4, as before");
    let old: FxInstance = minicbor::decode(&bytes).unwrap();
    assert!(!old.disabled);

    let disabled = FxInstance {
        disabled: true,
        ..fx
    };
    let bytes = cbor::encode(&disabled);
    assert_eq!(bytes[0], 0xa6, "map(6): key 7 added");
    assert_eq!(minicbor::decode::<FxInstance>(&bytes).unwrap(), disabled);

    let template = TemplateFx {
        kind: FxKind::Gate,
        params: disabled.params.clone(),
        bypass: false,
        disabled: false,
        uncompensated: false,
    };
    assert_eq!(cbor::encode(&template)[0], 0xa2, "keys 0 and 1 only");
    let template = TemplateFx {
        disabled: true,
        ..template
    };
    assert_eq!(
        minicbor::decode::<TemplateFx>(&cbor::encode(&template)).unwrap(),
        template
    );
    let channel = Channel::new(ChannelId(Uuid::from_u128(0x19)), "New", Width::Mono);
    let edits = ChannelTemplate {
        id: TemplateId(Uuid::from_u128(0x59)),
        name: "Gated".into(),
        inserts: vec![Some(template.clone())],
    }
    .edits(channel, 0, || FxId(Uuid::from_u128(0x39)))
    .unwrap();
    assert!(
        matches!(&edits[1], Edit::CreateFx { fx, .. } if fx.disabled),
        "a template makes the instance disabled"
    );
    let preset = PresetFx::of(&disabled);
    assert!(preset.disabled, "a stored strip keeps the disabled state");
    assert_eq!(
        minicbor::decode::<PresetFx>(&cbor::encode(&preset)).unwrap(),
        preset
    );
    assert_eq!(preset.instance(disabled.id, Width::Mono), disabled);

    let mut show = example_show();
    show.apply(&[Edit::SetFxDisabled {
        fx: COMP,
        disabled: true,
    }])
    .unwrap();
    assert_eq!(load_show(&cbor::encode(&show)), Ok(show));
}

/// Disabling keeps the position, the values, the key and the scene values;
/// scenes keep capturing the instance. A missing instance is refused.
#[test]
fn disabling_keeps_every_setting_and_the_scenes() {
    let mut show = example_show();
    let before = show.clone();
    show.apply(&[Edit::SetFxDisabled {
        fx: COMP,
        disabled: true,
    }])
    .unwrap();
    let comp = show.fx(COMP).unwrap();
    assert!(comp.disabled);
    assert_eq!(
        FxInstance {
            disabled: false,
            ..comp.clone()
        },
        *before.fx(COMP).unwrap()
    );
    assert_eq!(show.fx_owner(COMP), Some(StripRef::Channel(KICK)));
    assert_eq!(show.scenes, before.scenes);
    assert_eq!(
        show.capture(&RecallScope::everything()),
        before.capture(&RecallScope::everything())
    );
    show.apply(&[Edit::SetFxDisabled {
        fx: COMP,
        disabled: false,
    }])
    .unwrap();
    assert_eq!(show, before);

    let missing = FxId(Uuid::from_u128(0x99));
    assert_eq!(
        show.apply(&[Edit::SetFxDisabled {
            fx: missing,
            disabled: true,
        }]),
        Err(ModelError::NotFound(ObjectRef::Fx(missing)))
    );
}

/// An FX rule decides for its instance before the strip rules: with
/// Inserts it adds the instance to a scope that does not hold its strip's
/// inserts; with no group it takes the instance out of a scope that does.
#[test]
fn an_fx_rule_puts_one_instance_in_or_out_of_a_scope() {
    let show = example_show();
    let comp = ParamRef::FxBypass(COMP);
    let hpf = ParamRef::FxBypass(HPF);

    let mut scope = vox_fader_scope();
    scope.0.push(fx_rule(COMP, GroupSet::INSERTS));
    assert!(show.in_scope(&comp, &scope));
    assert!(!show.in_scope(&hpf, &scope), "the rule names one instance");
    let captured: Vec<_> = (show.capture(&scope).into_iter())
        .map(|setting| setting.target)
        .collect();
    assert_eq!(captured[0], comp, "kick comes first in capture order");
    assert!(captured.contains(&ParamRef::Channel(VOX, ChannelParam::Fader)));
    assert!(captured.iter().all(|target| target.fx() != Some(HPF)));

    let mut scope = RecallScope::everything();
    scope.0.push(fx_rule(COMP, GroupSet::EMPTY));
    assert!(!show.in_scope(&comp, &scope));
    assert!(show.in_scope(&hpf, &scope));
    assert!(show.in_scope(&ParamRef::Channel(KICK, ChannelParam::Fader), &scope));
}

/// A safe FX keeps its values, its bypass and its plug-in values through a
/// recall, while the other values of its strip change.
#[test]
fn a_safe_fx_keeps_values_bypass_and_plugin_values_through_a_recall() {
    let mut show = example_show();
    let ratio = FxKind::Compressor.params()[1];
    let tone = ParamRef::Plugin(PLUGIN, PluginParamId(7));
    let changes = [
        set(ParamRef::Fx(COMP, ratio.id), ParamValue::Number(ratio.min)),
        set(ParamRef::FxBypass(COMP), ParamValue::Switch(true)),
        set(tone, ParamValue::Number(0.1)),
        set(
            ParamRef::Channel(KICK, ChannelParam::Fader),
            ParamValue::Number(-20.0),
        ),
        set(
            ParamRef::Channel(KEYS, ChannelParam::Fader),
            ParamValue::Number(-3.0),
        ),
    ];
    show.apply_sets(&changes).unwrap();
    let mut safes = show.safes.clone();
    safes.0.push(fx_rule(COMP, GroupSet::INSERTS));
    safes.0.push(fx_rule(PLUGIN, GroupSet::INSERTS));
    show.apply(&[Edit::SetSafes(safes)]).unwrap();

    let verse = show.scene(VERSE).unwrap();
    let plan = show.plan_recall(verse, &show.scene_content(verse).unwrap());
    let targets: Vec<_> = (plan.start.iter().chain(&plan.end))
        .map(|set| set.target)
        .collect();
    assert!(
        targets.contains(&ParamRef::Channel(KEYS, ChannelParam::Fader)),
        "the plug-in's strip recalls its fader"
    );
    assert!(
        !targets.contains(&ParamRef::Channel(KICK, ChannelParam::Fader)),
        "the example safes hold the kick fader"
    );
    assert!(
        targets.iter().all(|target| target.fx().is_none()),
        "no value of a safe FX is recalled: {targets:?}"
    );
    show.apply_sets(&[plan.start, plan.end].concat()).unwrap();
    assert!(show.fx(COMP).unwrap().bypass);
    assert_eq!(show.param(&tone).unwrap().0, ParamValue::Number(0.1));
}

/// Validation: an FX rule names an existing instance, once per scope, with
/// no group or only Inserts. Removing the instance removes its rules.
#[test]
fn fx_rules_follow_the_validation_rules_and_go_with_their_instance() {
    let missing = FxId(Uuid::from_u128(0x99));
    let mut show = example_show();
    let safes = |rules: Vec<ScopeRule>| Edit::SetSafes(RecallScope(rules));
    assert_eq!(
        show.apply(&[safes(vec![fx_rule(missing, GroupSet::INSERTS)])]),
        Err(ModelError::NotFound(ObjectRef::Fx(missing)))
    );
    assert_eq!(
        show.apply(&[safes(vec![
            fx_rule(COMP, GroupSet::INSERTS),
            fx_rule(COMP, GroupSet::EMPTY),
        ])]),
        Err(ModelError::FxRule(COMP))
    );
    let fader = GroupSet::EMPTY.with(ParamGroup::FaderMute);
    assert_eq!(
        show.apply(&[safes(vec![fx_rule(COMP, fader)])]),
        Err(ModelError::FxRule(COMP))
    );

    let mut scene = show.scene(VERSE).unwrap().clone();
    scene.scope.0.push(fx_rule(COMP, GroupSet::EMPTY));
    show.apply(&[
        Edit::PutScene(scene),
        safes(vec![fx_rule(COMP, GroupSet::INSERTS)]),
    ])
    .unwrap();
    assert_eq!(load_show(&cbor::encode(&show)).as_ref(), Ok(&show));
    show.apply(&[Edit::RemoveFx(COMP)]).unwrap();
    assert_eq!(show.safes, RecallScope::default());
    assert_eq!(show.scene(VERSE).unwrap().scope, RecallScope::everything());
}

/// The update edit with every scene: a locked scene does not change, the
/// others get the instance's current values; a scene that did not hold
/// them gets them at their place in capture order, and nothing else of
/// any scene changes.
#[test]
fn update_fx_in_every_scene_skips_locked_scenes() {
    let mut show = with_vox_scene();
    let ratio = FxKind::Compressor.params()[1];
    show.apply_sets(&[
        set(ParamRef::Fx(COMP, ratio.id), ParamValue::Number(ratio.min)),
        set(ParamRef::FxBypass(COMP), ParamValue::Switch(true)),
        set(
            ParamRef::Channel(VOX, ChannelParam::Fader),
            ParamValue::Number(-40.0),
        ),
    ])
    .unwrap();
    let mut verse = show.scene(VERSE).unwrap().clone();
    verse.locked = true;
    show.apply(&[Edit::PutScene(verse.clone())]).unwrap();
    let before = show.clone();

    show.apply(&[Edit::UpdateFxInScenes {
        fx: COMP,
        scenes: Vec::new(),
    }])
    .unwrap();
    assert_eq!(show.scene(VERSE).unwrap(), &verse, "a locked scene stays");

    // The Vox scene held no FX value. It now holds COMP's current values,
    // before Vox's fader: Kick comes first in capture order.
    let mut held = vox_fader_scope();
    held.0.push(fx_rule(COMP, GroupSet::INSERTS));
    let expected = (before.capture(&held).into_iter())
        .map(|setting| {
            if setting.target == ParamRef::Channel(VOX, ChannelParam::Fader) {
                *stored(&before, VOX_ONLY).last().unwrap()
            } else {
                setting
            }
        })
        .collect::<Vec<_>>();
    let scene = show.scene(VOX_ONLY).unwrap();
    assert_eq!(stored(&show, VOX_ONLY), expected);
    assert_eq!(scene.scope, vox_fader_scope(), "the scope does not change");
    assert_eq!(
        fx_values(&show, VOX_ONLY, COMP)[0],
        (ParamRef::FxBypass(COMP), ParamValue::Switch(true))
    );
}

/// The update edit with named scenes: it replaces the old values of the
/// instance in place and leaves the other scenes; a named locked scene or
/// a missing scene refuses the whole edit.
#[test]
fn update_fx_in_named_scenes_refuses_a_locked_scene() {
    let mut show = with_vox_scene();
    show.apply_sets(&[set(ParamRef::FxBypass(HPF), ParamValue::Switch(true))])
        .unwrap();
    let vox_scene = show.scene(VOX_ONLY).unwrap().clone();
    let old = stored(&show, VERSE);
    show.apply(&[Edit::UpdateFxInScenes {
        fx: HPF,
        scenes: vec![VERSE],
    }])
    .unwrap();
    assert_eq!(show.scene(VOX_ONLY).unwrap(), &vox_scene);
    let new = &stored(&show, VERSE);
    assert_eq!(new.len(), old.len(), "replaced in place");
    for (old, new) in old.iter().zip(new) {
        assert_eq!(old.target, new.target);
        if new.target == ParamRef::FxBypass(HPF) {
            assert_eq!(new.value, ParamValue::Switch(true));
        } else {
            assert_eq!(old.value, new.value);
        }
    }

    let mut verse = show.scene(VERSE).unwrap().clone();
    verse.locked = true;
    show.apply(&[Edit::PutScene(verse)]).unwrap();
    let before = show.clone();
    let update = |scenes| Edit::UpdateFxInScenes { fx: HPF, scenes };
    assert_eq!(
        show.apply(&[update(vec![VOX_ONLY, VERSE])]),
        Err(ModelError::SceneLocked(VERSE))
    );
    let missing = SceneId(Uuid::from_u128(0x99));
    assert_eq!(
        show.apply(&[update(vec![missing])]),
        Err(ModelError::NotFound(ObjectRef::Scene(missing)))
    );
    assert_eq!(show, before, "a refused edit changes no scene");
}
