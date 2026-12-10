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
//!   (`RackHost::set_value`). [`Feedback::echo`] says to drop that write.
//!   It knows every edit of a parameter that is still on its way back, so
//!   the echo of an older edit is not taken for a value of the operator
//!   while the operator drags the control in the window.
//! - **Metadata.** [`param`] maps the worker's `ParameterMetadata`.

use std::collections::{BTreeMap, VecDeque};

use lambda_model::PluginParamId;
use lambda_protocol::PluginParam;
use sp_protocol::payload::ParameterMetadata;

/// VST3 parameter flags (`ParameterInfo::flags`).
const READ_ONLY: u32 = 1 << 1;
const LIST: u32 = 1 << 3;
const HIDDEN: u32 = 1 << 4;
const BYPASS: u32 = 1 << 16;

/// The feedback cursor of one plug-in instance and its echo filter.
#[derive(Debug, Default)]
pub(super) struct Feedback {
    /// The instance epoch and the revision of the last snapshot.
    pub(super) epoch: u64,
    pub(super) revision: u64,
    /// The last value seen of each parameter in this epoch, as `f64` bits.
    seen: BTreeMap<u32, u64>,
    /// The window edits of each parameter that the engine has not sent back
    /// yet, oldest first, as `f32` bits. At most [`ECHOES`] of a parameter.
    echo: BTreeMap<PluginParamId, VecDeque<u32>>,
}

/// The most window edits of one parameter that wait for their echo. The
/// engine takes the news about 30 times a second and the supervisor reads
/// the feedback 20 times a second, so more than a few wait only when the
/// engine does not commit them; the oldest then go.
const ECHOES: usize = 16;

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
    /// goes into `values` and into the echo filter.
    pub(super) fn window_edits(
        &mut self,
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
                self.expect_echo(id, value);
                edits.push((id, value));
            }
        }
        edits
    }

    /// The values of an instance whose parameters were all read (`read`),
    /// for its writable, visible parameters that `values` (the show's) does
    /// not hold. Each goes into `values` and into the echo filter, as a
    /// window edit does: the engine commits it and does not send it back.
    pub(super) fn adopt(
        &mut self,
        read: &BTreeMap<PluginParamId, (PluginParam, f32)>,
        values: &mut BTreeMap<PluginParamId, f32>,
    ) -> Vec<(PluginParamId, f32)> {
        let mut adopted = Vec::new();
        for (id, (param, value)) in read {
            if !param.read_only && !param.hidden && !values.contains_key(id) {
                values.insert(*id, *value);
                self.expect_echo(*id, *value);
                adopted.push((*id, *value));
            }
        }
        adopted
    }

    /// True if a write of `value` to `param` is the engine's echo of a
    /// window edit, which the plug-in has already. The echo also ends the
    /// wait for every older edit of the parameter: the engine takes only
    /// the latest value of each, so their echoes do not come. A write that
    /// is no echo is a value of the operator and ends every wait of the
    /// parameter.
    pub(super) fn echo(&mut self, param: PluginParamId, value: f32) -> bool {
        let Some(waiting) = self.echo.get_mut(&param) else {
            return false;
        };
        let echo = waiting.iter().position(|bits| *bits == value.to_bits());
        match echo {
            Some(index) if index + 1 < waiting.len() => {
                waiting.drain(..=index);
            }
            _ => {
                self.echo.remove(&param);
            }
        }
        echo.is_some()
    }

    /// Keeps a window edit that goes to the engine, for [`Self::echo`].
    fn expect_echo(&mut self, param: PluginParamId, value: f32) {
        let waiting = self.echo.entry(param).or_default();
        if waiting.len() == ECHOES {
            waiting.pop_front();
        }
        waiting.push_back(value.to_bits());
    }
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
    /// repeats it later is not, and the engine's write of it back is
    /// dropped once. Another write goes to the plug-in.
    #[test]
    fn a_window_edit_comes_once_and_does_not_echo() {
        let mut feedback = Feedback::default();
        let mut values = BTreeMap::from([(PluginParamId(1), 0.5_f32)]);
        let changed = feedback.accept(2, 1, &[(1, 0.75)]);
        let edits = feedback.window_edits(&changed, visible, &mut values, |_| None);
        assert_eq!(edits, [(PluginParamId(1), 0.75)]);
        assert_eq!(values[&PluginParamId(1)].to_bits(), 0.75_f32.to_bits());
        let again = feedback.accept(2, 2, &[(1, 0.75), (2, 0.5)]);
        assert_eq!(again, [(PluginParamId(2), 0.5)]);
        assert!(feedback.echo(PluginParamId(1), 0.75), "the echo is dropped");
        assert!(!feedback.echo(PluginParamId(1), 0.75), "only once");
        let changed = feedback.accept(2, 3, &[(1, 0.25)]);
        feedback.window_edits(&changed, visible, &mut values, |_| None);
        assert!(
            !feedback.echo(PluginParamId(1), 0.5),
            "an operator write goes"
        );
    }

    /// Defect: the filter kept only the newest edit of a parameter. While
    /// the operator dragged a control in the window, the echo of an older
    /// edit came after a newer edit, was taken for a value of the operator
    /// and was written to the plug-in: the control jumped back. Each edit
    /// that is on its way back is an echo; a value of the operator ends
    /// them all.
    #[test]
    fn the_echo_of_an_older_edit_is_still_an_echo() {
        let mut feedback = Feedback::default();
        let mut values = BTreeMap::from([(PluginParamId(1), 0.4_f32)]);
        for (revision, value) in [(1, 0.5), (2, 0.6), (3, 0.7)] {
            let changed = feedback.accept(2, revision, &[(1, value)]);
            feedback.window_edits(&changed, visible, &mut values, |_| None);
        }
        assert!(feedback.echo(PluginParamId(1), 0.5), "the oldest edit");
        assert!(feedback.echo(PluginParamId(1), 0.7), "the newest edit");
        assert!(
            !feedback.echo(PluginParamId(1), 0.6),
            "the engine took 0.7, so 0.6 does not come back: this is the operator"
        );

        let changed = feedback.accept(2, 4, &[(1, 0.8)]);
        feedback.window_edits(&changed, visible, &mut values, |_| None);
        assert!(!feedback.echo(PluginParamId(1), 0.3), "the operator");
        assert!(
            !feedback.echo(PluginParamId(1), 0.8),
            "the engine committed 0.8 after the operator's value, so it is written"
        );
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
            (feedback.window_edits(&changed, visible, &mut values, known)).is_empty(),
            "unknown or unchanged"
        );
        let changed = feedback.accept(2, 2, &[(2, 0.6), (3, 0.8), (4, 0.2)]);
        let edits = feedback.window_edits(&changed, visible, &mut values, known);
        assert_eq!(edits, [(PluginParamId(2), 0.6)]);
        assert_eq!(values.len(), 1);
    }

    /// Spec: a started instance gives the show the real value of each
    /// writable, visible parameter that the show does not hold, so a
    /// scene, a ramp or an undo never starts from a guess. A value that the
    /// show holds stays, and the engine's write back is dropped.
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
        let mut feedback = Feedback::default();
        let mut values = BTreeMap::from([(PluginParamId(1), 0.5_f32)]);
        let adopted = feedback.adopt(&read, &mut values);
        assert_eq!(adopted, [(PluginParamId(2), 0.75)]);
        assert_eq!(values[&PluginParamId(1)].to_bits(), 0.5_f32.to_bits());
        assert!(feedback.echo(PluginParamId(2), 0.75), "no write back");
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
