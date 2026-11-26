//! Automix groups in the show document (`spec/dsp/automix.md`).

#[path = "support/example.rs"]
mod example;

use lambda_model::{
    AutomixGroup, AutomixGroupId, AutomixMemberParam, Edit, ParamRef, ParamSet, ParamValue, Show,
    cbor,
};
use uuid::Uuid;

use example::*;

const PANEL: AutomixGroupId = AutomixGroupId(Uuid::from_u128(0xa1));

/// A show from before automix groups keeps its bytes: no show key 23. A
/// show with a group, a member's weight and bypass round-trips.
#[test]
fn an_old_show_document_loads_unchanged() {
    let show = example_show();
    let bytes = cbor::encode(&show);
    let loaded: Show = lambda_model::load_show(&bytes).unwrap();
    assert_eq!(loaded, show);
    assert_eq!(cbor::encode(&loaded), bytes, "no new key appears");

    let mut grouped = show;
    grouped
        .apply(&[
            Edit::AddAutomixGroup(AutomixGroup::new(PANEL, "Panel")),
            Edit::SetAutomixMember {
                group: PANEL,
                channel: VOX,
                member: true,
            },
        ])
        .unwrap();
    grouped
        .apply_sets(&[ParamSet {
            target: ParamRef::AutomixMember(VOX, AutomixMemberParam::Weight),
            value: ParamValue::Number(6.0),
            ramp: None,
        }])
        .unwrap();
    let bytes = cbor::encode(&grouped);
    assert_eq!(lambda_model::load_show(&bytes).unwrap(), grouped);
}
