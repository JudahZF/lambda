//! The plug-in state blob of the show model (`PluginFx::state`): the VST3
//! component and controller streams that the worker saves, as one CBOR
//! array `[1, component, controller]`.

use minicbor::bytes::ByteVec;
use sp_protocol::payload::StateRestore;

/// The version of the blob.
const VERSION: u8 = 1;

/// The blob of a saved state.
pub(super) fn encode(state: &StateRestore) -> Vec<u8> {
    let document = (
        VERSION,
        ByteVec::from(state.component.clone()),
        ByteVec::from(state.controller.clone()),
    );
    lambda_model::cbor::encode(&document)
}

/// The state in `blob`, or `None` for an empty or foreign blob.
pub(super) fn decode(blob: &[u8]) -> Option<StateRestore> {
    let (version, component, controller): (u8, ByteVec, ByteVec) =
        lambda_model::cbor::decode(blob).ok()?;
    (version == VERSION).then(|| StateRestore {
        component: component.to_vec(),
        controller: controller.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved state comes back as the same two streams.
    #[test]
    fn a_state_blob_round_trips() {
        let state = StateRestore {
            component: vec![1, 2, 3],
            controller: vec![9],
        };
        let back = decode(&encode(&state)).unwrap();
        assert_eq!(
            (back.component, back.controller),
            (state.component, state.controller)
        );
        assert!(decode(&[]).is_none());
    }
}
