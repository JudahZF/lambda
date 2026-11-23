//! Output alignment groups (`Patch::groups`, `OutputPatch::group`) and
//! compensation off for one FX (`FxInstance::uncompensated`): the edits,
//! their errors, and documents written before them.

#[path = "support/example.rs"]
mod example;

use lambda_model::cbor;
use lambda_model::{
    AlignmentGroup, AlignmentGroupId, ChannelTemplate, Edit, FxInstance, IoChannel,
    MAX_ALIGNMENT_GROUPS, MAX_FIXED_LATENCY_US, ModelError, ObjectRef, OutputPatch, OutputSource,
    PresetFx, StripRef, TemplateFx, TemplateId, load_show,
};
use uuid::Uuid;

use example::*;

const HOUSE: AlignmentGroupId = AlignmentGroupId(Uuid::from_u128(0x91));

fn group(id: AlignmentGroupId, name: &str) -> AlignmentGroup {
    AlignmentGroup {
        id,
        name: name.into(),
        fixed_us: None,
    }
}

/// Groups are added, renamed, given a fixed latency and removed by edits.
/// An output names its group by the first channel of its patch entry; an
/// output of a removed group returns to the default group. The default
/// group has a fixed latency too.
#[test]
fn alignment_group_edits() {
    let mut show = example_show();
    show.apply(&[
        Edit::AddAlignmentGroup(group(HOUSE, "House")),
        Edit::SetOutputGroup {
            output: IoChannel(2),
            group: Some(HOUSE),
        },
        Edit::RenameAlignmentGroup {
            group: HOUSE,
            name: "Monitors".into(),
        },
        Edit::SetGroupLatency {
            group: Some(HOUSE),
            fixed_us: Some(3_000),
        },
        Edit::SetGroupLatency {
            group: None,
            fixed_us: Some(MAX_FIXED_LATENCY_US),
        },
    ])
    .unwrap();
    assert_eq!(
        show.patch.groups,
        [AlignmentGroup {
            id: HOUSE,
            name: "Monitors".into(),
            fixed_us: Some(3_000),
        }]
    );
    assert_eq!(show.patch.default_fixed_us, Some(MAX_FIXED_LATENCY_US));
    let mon = |show: &lambda_model::Show| {
        *(show.patch.outputs.iter())
            .find(|output| output.source == OutputSource::Bus(MON))
            .unwrap()
    };
    assert_eq!(mon(&show).group, Some(HOUSE));
    let bytes = cbor::encode(&show);
    assert_eq!(load_show(&bytes), Ok(show.clone()));

    // A patch that replaces the entry at the same first output and names
    // no group keeps the group of the entry, also with another source; a
    // patch that names a group puts the entry there.
    let at = |show: &lambda_model::Show, n| {
        *(show.patch.outputs.iter())
            .find(|output| output.output == IoChannel(n))
            .unwrap()
    };
    show.apply(&[Edit::PatchOutput(OutputPatch::new(
        OutputSource::Bus(MON),
        IoChannel(2),
    ))])
    .unwrap();
    assert_eq!(mon(&show).group, Some(HOUSE));
    show.apply(&[Edit::PatchOutput(OutputPatch::new(
        OutputSource::Bus(VERB),
        IoChannel(2),
    ))])
    .unwrap();
    assert_eq!(at(&show, 2).source, OutputSource::Bus(VERB));
    assert_eq!(at(&show, 2).group, Some(HOUSE));
    // An entry that starts at another output is a new entry: the default
    // group.
    show.apply(&[Edit::PatchOutput(OutputPatch::new(
        OutputSource::Bus(MON),
        IoChannel(3),
    ))])
    .unwrap();
    assert_eq!(mon(&show).group, None);
    show.apply(&[
        Edit::PatchOutput(OutputPatch {
            group: Some(HOUSE),
            ..OutputPatch::new(OutputSource::Bus(MON), IoChannel(2))
        }),
        Edit::RemoveAlignmentGroup(HOUSE),
    ])
    .unwrap();
    assert!(show.patch.groups.is_empty());
    assert_eq!(mon(&show).group, None);
}

/// Each group rule names its fault, and a failed edit changes nothing.
#[test]
fn alignment_group_faults() {
    let show = example_show();
    let refused = |edits: &[Edit]| {
        let mut copy = show.clone();
        let error = copy.apply(edits).unwrap_err();
        assert_eq!(copy, show);
        error
    };
    assert_eq!(
        refused(&[Edit::SetOutputGroup {
            output: IoChannel(1),
            group: None,
        }]),
        ModelError::NotPatched(IoChannel(1))
    );
    assert_eq!(
        refused(&[Edit::SetOutputGroup {
            output: IoChannel(0),
            group: Some(HOUSE),
        }]),
        ModelError::NotFound(ObjectRef::AlignmentGroup(HOUSE))
    );
    assert_eq!(
        refused(&[Edit::PatchOutput(OutputPatch {
            group: Some(HOUSE),
            ..OutputPatch::new(OutputSource::Bus(MON), IoChannel(2))
        })]),
        ModelError::NotFound(ObjectRef::AlignmentGroup(HOUSE))
    );
    assert_eq!(
        refused(&[Edit::SetGroupLatency {
            group: Some(HOUSE),
            fixed_us: None,
        }]),
        ModelError::NotFound(ObjectRef::AlignmentGroup(HOUSE))
    );
    assert_eq!(
        refused(&[Edit::SetGroupLatency {
            group: None,
            fixed_us: Some(MAX_FIXED_LATENCY_US + 1),
        }]),
        ModelError::FixedLatency(MAX_FIXED_LATENCY_US + 1)
    );
    let too_many: Vec<Edit> = (0..=MAX_ALIGNMENT_GROUPS)
        .map(|n| Edit::AddAlignmentGroup(group(AlignmentGroupId::generate(), &format!("{n}"))))
        .collect();
    assert_eq!(refused(&too_many), ModelError::TooManyAlignmentGroups(17));
    // A group's ID is unique across every object of the show.
    assert_eq!(
        refused(&[Edit::AddAlignmentGroup(group(
            AlignmentGroupId(MAIN.0),
            "Main"
        ))]),
        ModelError::DuplicateId(ObjectRef::AlignmentGroup(AlignmentGroupId(MAIN.0)))
    );
}

/// A document from before groups and the compensation switch loads with
/// their defaults, and a show at the defaults writes none of their keys:
/// the patch is a map of two keys, each output a map of two keys, and an
/// FX instance has no key 8.
#[test]
fn old_documents_load_and_defaults_write_no_new_keys() {
    let show = example_show();
    assert!(show.patch.groups.is_empty());
    assert_eq!(cbor::encode(&show.patch)[0], 0xa2);
    assert_eq!(cbor::encode(&show.patch.outputs[0])[0], 0xa2);
    let fx = show.fx(COMP).unwrap();
    assert!(!fx.uncompensated);
    let mut on = fx.clone();
    on.uncompensated = true;
    assert_eq!(
        cbor::encode(&on).len(),
        cbor::encode(fx).len() + 2,
        "key 8 and true"
    );
    assert_eq!(load_show(&cbor::encode(&show)), Ok(show));
}

/// Compensation off is structure, not a parameter (so no scene holds it):
/// an edit sets it, and a template and a preset keep it.
#[test]
fn compensation_off_is_kept_by_templates_and_presets() {
    let mut show = example_show();
    show.apply(&[Edit::SetFxUncompensated {
        fx: COMP,
        uncompensated: true,
    }])
    .unwrap();
    let fx = show.fx(COMP).unwrap().clone();
    assert!(fx.uncompensated);
    assert!(PresetFx::of(&fx).instance(fx.id, fx.width).uncompensated);

    let template = ChannelTemplate {
        id: TemplateId(Uuid::from_u128(0x52)),
        name: "Late".into(),
        inserts: vec![Some(TemplateFx {
            kind: fx.kind,
            params: fx.params.clone(),
            bypass: false,
            disabled: false,
            uncompensated: true,
        })],
    };
    let channel = lambda_model::Channel::new(lambda_model::ChannelId::generate(), "Late", fx.width);
    let id = channel.id;
    let edits = template
        .edits(channel, 0, lambda_model::FxId::generate)
        .unwrap();
    show.apply(&edits).unwrap();
    let inserts = show.strip(StripRef::Channel(id)).unwrap().inserts();
    let made: &FxInstance = show.fx(inserts[0].unwrap()).unwrap();
    assert!(made.uncompensated);
}
