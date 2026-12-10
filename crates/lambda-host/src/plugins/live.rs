//! The live side of a running plug-in: what its worker reports beyond the
//! audio. Pure logic for the supervisor ([`super::supervisor`]).
//!
//! - **Feedback.** The worker publishes the latest value of each parameter
//!   that the plug-in changed (an edit in its window, its own output
//!   parameters, a controller refresh after a restart) in its bank
//!   (`ParameterFeedbackBank`). Each snapshot holds every value of the
//!   instance (its epoch), so [`Feedback::accept`] keeps the last value
//!   that it saw of each and returns only the new ones.
//! - **Window edits.** A new value of a writable, visible parameter that
//!   differs from the value that Lambda knows is a window edit
//!   ([`Feedback::window_edits`]). Lambda knows the show's value, else the
//!   value that the live metadata read gave. A value that Lambda does not
//!   know yet is not an edit.
//! - **Adoption.** When every parameter of a started instance was read,
//!   the values of its writable, visible parameters that the show does not
//!   hold go to the engine as window edits ([`Feedback::adopt`]). So the
//!   show knows the real value of each parameter that a scene can store,
//!   and a recall, a ramp or an undo never starts from a guess.
//! - **Echo.** The engine commits a window edit and sends it back
//!   (`RackHost::set_value`). The control thread's handle drops that write
//!   ([`super::Plugins`], `set_value`): the plug-in has the value already.
//! - **Settle.** Some plug-ins show a written value only after they
//!   played it, so a written parameter is read once more after two blocks
//!   ([`settled`]).
//! - **Metadata.** [`param`] maps the worker's `ParameterMetadata`.

use std::collections::BTreeMap;

use lambda_model::PluginParamId;
use lambda_protocol::PluginParam;
use sp_protocol::payload::ParameterMetadata;

/// VST3 parameter flags (`ParameterInfo::flags`).
const READ_ONLY: u32 = 1 << 1;
const LIST: u32 = 1 << 3;
const HIDDEN: u32 = 1 << 4;
const BYPASS: u32 = 1 << 16;

/// The feedback cursor of one plug-in instance.
#[derive(Debug, Default)]
pub(super) struct Feedback {
    /// The instance epoch and the revision of the last snapshot.
    pub(super) epoch: u64,
    pub(super) revision: u64,
    /// The last value seen of each parameter in this epoch, as `f64` bits.
    seen: BTreeMap<u32, u64>,
}

impl Feedback {
    /// Takes a snapshot of the instance's feedback: the parameters whose
    /// value is new since the last snapshot of the same epoch. A new epoch
    /// (a new instance) starts again.
    pub(super) fn accept(
        &mut self,
        epoch: u64,
        revision: u64,
        values: &[(u32, f64)],
    ) -> Vec<(PluginParamId, f64)> {
        if epoch != self.epoch {
            self.seen.clear();
        }
        self.epoch = epoch;
        self.revision = revision;
        values
            .iter()
            .filter(|(id, value)| {
                value.is_finite()
                    && (0.0..=1.0).contains(value)
                    && self.seen.insert(*id, value.to_bits()) != Some(value.to_bits())
            })
            .map(|&(id, value)| (PluginParamId(id), value))
            .collect()
    }

    /// The window edits among `changed`: parameters that `visible` knows
    /// as neither read-only nor hidden, whose value differs from the one in
    /// `values` (the show's), else from `known` (the live read). Each edit
    /// goes into `values`.
    pub(super) fn window_edits(
        changed: &[(PluginParamId, f64)],
        visible: impl Fn(PluginParamId) -> bool,
        values: &mut BTreeMap<PluginParamId, f32>,
        known: impl Fn(PluginParamId) -> Option<f32>,
    ) -> Vec<(PluginParamId, f32)> {
        let mut edits = Vec::new();
        for &(id, value) in changed {
            let writable = visible(id);
            #[allow(clippy::cast_possible_truncation, reason = "a normalized value")]
            let value = value as f32;
            let before = values.get(&id).copied().or_else(|| known(id));
            if writable && before.is_some_and(|before| before.to_bits() != value.to_bits()) {
                values.insert(id, value);
                edits.push((id, value));
            }
        }
        edits
    }

    /// The values of an instance whose parameters were all read (`read`),
    /// for its writable, visible parameters that `values` (the show's) does
    /// not hold. Each goes into `values`, as a window edit does.
    pub(super) fn adopt(
        read: &BTreeMap<PluginParamId, (PluginParam, f32)>,
        values: &mut BTreeMap<PluginParamId, f32>,
    ) -> Vec<(PluginParamId, f32)> {
        let mut adopted = Vec::new();
        for (id, (param, value)) in read {
            if !param.read_only && !param.hidden && !values.contains_key(id) {
                values.insert(*id, *value);
                adopted.push((*id, *value));
            }
        }
        adopted
    }
}

/// The written parameters to read again at this feedback poll, when the
/// bank counts `blocks` blocks. A parameter gets the count of the first
/// poll after its write (`None` before that poll), and is due after two
/// more blocks: the first of them can be older than the write. A new write
/// starts again.
pub(super) fn settled(
    settle: &mut BTreeMap<PluginParamId, Option<u64>>,
    blocks: u64,
) -> Vec<PluginParamId> {
    let mut due = Vec::new();
    settle.retain(|id, since| match *since {
        Some(since) if blocks >= since + 2 => {
            due.push(*id);
            false
        }
        Some(_) => true,
        None => {
            *since = Some(blocks);
            true
        }
    });
    due
}

/// The parameter, its value and its display text, from the worker's
/// metadata. `None` for an ID outside the VST3 range.
pub(super) fn param(metadata: &ParameterMetadata) -> Option<(PluginParam, f32, String)> {
    let flag = |bit: u32| metadata.flags & bit != 0;
    #[allow(clippy::cast_possible_truncation, reason = "normalized values")]
    let (default, value) = (
        metadata.default_normalized as f32,
        metadata.normalized as f32,
    );
    let param = PluginParam {
        id: PluginParamId(u32::try_from(metadata.id.value).ok()?),
        name: metadata.name.clone(),
        unit: metadata.unit.clone(),
        default,
        steps: u32::try_from(metadata.step_count).unwrap_or(0),
        read_only: flag(READ_ONLY),
        hidden: flag(HIDDEN),
        list: flag(LIST),
        bypass: flag(BYPASS),
    };
    Some((param, value, metadata.formatted.clone()))
}

#[cfg(test)]
mod tests {
    use sp_protocol::payload::ParameterId;

    use super::*;

    /// Parameters 1 and 2 are visible and writable; 3 is read-only and 4
    /// hidden.
    fn visible(id: PluginParamId) -> bool {
        id.0 <= 2
    }

    /// Spec: a value changed in the window is one edit; the snapshot that
    /// repeats it later is not.
    #[test]
    fn a_window_edit_comes_once() {
        let mut feedback = Feedback::default();
        let mut values = BTreeMap::from([(PluginParamId(1), 0.5_f32)]);
        let changed = feedback.accept(2, 1, &[(1, 0.75)]);
        let edits = Feedback::window_edits(&changed, visible, &mut values, |_| None);
        assert_eq!(edits, [(PluginParamId(1), 0.75)]);
        assert_eq!(values[&PluginParamId(1)].to_bits(), 0.75_f32.to_bits());
        let again = feedback.accept(2, 2, &[(1, 0.75), (2, 0.5)]);
        assert_eq!(again, [(PluginParamId(2), 0.5)]);
    }

    /// Defect: a plug-in that shows a written value only after it played it
    /// (a DPF plug-in with no window) showed the old value for good: the
    /// read came before the next block. A written parameter is read again
    /// after two more blocks, and a write in that time starts again.
    #[test]
    fn a_written_parameter_is_read_again_after_two_more_blocks() {
        let (gain, mix) = (PluginParamId(1), PluginParamId(2));
        let mut settle = BTreeMap::from([(gain, None)]);
        assert_eq!(settled(&mut settle, 10), [], "the first poll counts");
        assert_eq!(settled(&mut settle, 11), [], "one block can be older");
        settle.insert(mix, None);
        assert_eq!(settled(&mut settle, 12), [gain]);
        settle.insert(mix, None);
        assert_eq!(settled(&mut settle, 20), [], "a new write starts again");
        assert_eq!(settled(&mut settle, 22), [mix]);
        assert!(settle.is_empty());
    }

    /// Spec: a value that Lambda does not know yet, or that equals the
    /// known one, is not an edit. Read-only and hidden parameters never
    /// become show values.
    #[test]
    fn only_a_change_of_a_known_visible_value_is_an_edit() {
        let mut feedback = Feedback::default();
        let mut values = BTreeMap::new();
        let known = |id: PluginParamId| (id == PluginParamId(2)).then_some(0.5);
        let changed = feedback.accept(2, 1, &[(1, 0.3), (2, 0.5), (3, 0.9), (4, 0.1)]);
        assert_eq!(changed.len(), 4);
        assert!(
            (Feedback::window_edits(&changed, visible, &mut values, known)).is_empty(),
            "unknown or unchanged"
        );
        let changed = feedback.accept(2, 2, &[(2, 0.6), (3, 0.8), (4, 0.2)]);
        let edits = Feedback::window_edits(&changed, visible, &mut values, known);
        assert_eq!(edits, [(PluginParamId(2), 0.6)]);
        assert_eq!(values.len(), 1);
    }

    /// Spec: a started instance gives the show the real value of each
    /// writable, visible parameter that the show does not hold, so a
    /// scene, a ramp or an undo never starts from a guess. A value that the
    /// show holds stays.
    #[test]
    fn a_started_instance_gives_the_show_its_unknown_values() {
        let param = |id: u32, read_only: bool, hidden: bool| PluginParam {
            id: PluginParamId(id),
            name: String::new(),
            unit: String::new(),
            default: 0.0,
            steps: 0,
            read_only,
            hidden,
            list: false,
            bypass: false,
        };
        let read = BTreeMap::from([
            (PluginParamId(1), (param(1, false, false), 0.25)),
            (PluginParamId(2), (param(2, false, false), 0.75)),
            (PluginParamId(3), (param(3, true, false), 0.5)),
            (PluginParamId(4), (param(4, false, true), 0.5)),
        ]);
        let mut values = BTreeMap::from([(PluginParamId(1), 0.5_f32)]);
        let adopted = Feedback::adopt(&read, &mut values);
        assert_eq!(adopted, [(PluginParamId(2), 0.75)]);
        assert_eq!(values[&PluginParamId(1)].to_bits(), 0.5_f32.to_bits());
    }

    /// Spec: a new instance (epoch) reports every value again.
    #[test]
    fn a_new_instance_starts_again() {
        let mut feedback = Feedback::default();
        assert_eq!(feedback.accept(2, 1, &[(1, 0.5)]).len(), 1);
        assert!(feedback.accept(2, 2, &[(1, 0.5)]).is_empty());
        assert_eq!(feedback.accept(4, 1, &[(1, 0.5)]).len(), 1);
        assert!(feedback.accept(4, 2, &[(1, f64::NAN)]).is_empty());
    }

    /// Spec: the live metadata gives the flags that the scan does not have.
    #[test]
    fn metadata_gives_the_flags_and_the_text() {
        let metadata = ParameterMetadata {
            id: ParameterId { value: 9 },
            normalized: 1.0,
            default_normalized: 0.0,
            step_count: 1,
            flags: 1 | HIDDEN | LIST | BYPASS,
            name: "Bypass".into(),
            unit: String::new(),
            formatted: "On".into(),
        };
        let (param, value, text) = param(&metadata).expect("a VST3 ID");
        assert!(param.hidden && param.list && param.bypass && !param.read_only);
        assert_eq!((param.steps, value, text.as_str()), (1, 1.0, "On"));
    }
}
