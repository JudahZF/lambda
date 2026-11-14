//! Scene requests: store, update, scope, safes, recall, Go, Next,
//! Previous, `SetNext` and Undo, and the undo record.
//!
//! A recall (by `Recall` or `Go`, from any client, MIDI or OSC) commits its
//! parameter sets, then one `SetScenePointers` edit: the scene is the last
//! scene, the scene after it is the next scene, and `undo` is set. The
//! engine keeps, in memory, the values that the recall changed as they
//! were just before it, and the pointers before it. Undo recalls those
//! values over the scene's ramp time and puts the pointers back. One
//! level: a new recall replaces the record, and Undo uses it up.
//!
//! A recall of preamp gain and pad (`Show::plan_preamp_recall`) commits its
//! `SetPreamp` edits in the same transaction as the pointers, at the start
//! of the recall; the record keeps the values before it.

use std::time::{Duration, Instant};

use lambda_model::{
    Edit, ModelError, ObjectRef, ParamSet, ParamValue, PreampSetting, Ramp, RecallPlan,
    RecallScope, Scene, SceneId, ScenePointers, Setting, Show,
};
use lambda_protocol::{Failure, Response, SceneRequest};

use super::{EngineControl, Outgoing};

/// What the last recall changed, as it was just before it.
#[derive(Debug)]
pub(super) struct UndoRecord {
    /// One value per parameter that the recall set, from the show (a
    /// running ramp counts as its target).
    values: Vec<Setting>,
    /// The gain and pad of each preamp that the recall changed.
    preamps: Vec<PreampSetting>,
    /// The pointers before the recall.
    pointers: ScenePointers,
    /// The ramp time of the recalled scene.
    ramp: Ramp,
}

impl UndoRecord {
    /// True if every object that the record names is still in `show`.
    fn holds(&self, show: &Show) -> bool {
        let scenes = [self.pointers.last, self.pointers.next];
        self.values
            .iter()
            .all(|setting| show.param(&setting.target).is_ok())
            && (self.preamps.iter()).all(|setting| show.preamp(setting.preamp).is_ok())
            && scenes
                .into_iter()
                .flatten()
                .all(|id| show.scene(id).is_ok())
    }
}

impl EngineControl {
    pub(super) fn scene_request(
        &mut self,
        request: SceneRequest,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let pointers = self.show.pointers;
        let edit = match request {
            SceneRequest::Store {
                id,
                number,
                name,
                ramp,
                scope,
            } => {
                if self.show.scenes.iter().any(|scene| scene.id == id) {
                    return self.invalid(ModelError::DuplicateId(ObjectRef::Scene(id)));
                }
                Edit::PutScene(Scene::capture(&self.show, id, number, name, ramp, scope))
            }
            SceneRequest::Update(id) => {
                let scene = match self.show.scene(id) {
                    Ok(scene) => scene,
                    Err(error) => return self.invalid(error),
                };
                Edit::PutScene(Scene {
                    values: self.show.capture(&scene.scope),
                    preamps: self.show.capture_preamps(&scene.scope),
                    ..scene.clone()
                })
            }
            SceneRequest::Scope { scene, scope } => {
                let mut scene = match self.show.scene(scene) {
                    Ok(scene) => scene.clone(),
                    Err(error) => return self.invalid(error),
                };
                scene.scope = scope;
                Edit::PutScene(scene)
            }
            SceneRequest::Safes(safes) => Edit::SetSafes(safes),
            SceneRequest::Recall(id) => return self.recall_scene(id, now, out),
            SceneRequest::Go => {
                return match pointers.next {
                    Some(id) => self.recall_scene(id, now, out),
                    None => Response::Failed(Failure::NothingToRecall),
                };
            }
            SceneRequest::Next => Edit::SetScenePointers(ScenePointers {
                next: self.show.scene_after(pointers.next),
                ..pointers
            }),
            SceneRequest::Previous => Edit::SetScenePointers(ScenePointers {
                next: self.show.scene_before(pointers.next).or(pointers.next),
                ..pointers
            }),
            SceneRequest::SetNext(next) => {
                Edit::SetScenePointers(ScenePointers { next, ..pointers })
            }
            SceneRequest::Undo => return self.undo_recall(now, out),
        };
        if edit == Edit::SetScenePointers(pointers) {
            return Response::Done;
        }
        self.edits(vec![edit], now, out, false)
    }

    /// Recalls the scene `id`, makes it the last scene and the scene after
    /// it the next scene, and keeps the undo record.
    fn recall_scene(&mut self, id: SceneId, now: Instant, out: &mut Vec<Outgoing>) -> Response {
        let scene = match self.show.scene(id) {
            Ok(scene) => scene.clone(),
            Err(error) => return self.invalid(error),
        };
        let before = self.show.pointers;
        let preamps = self.show.plan_preamp_recall(&scene);
        let preamps_before = self.preamps_before(&preamps);
        let (response, values) = self.recall(&scene, now, out);
        if !matches!(response, Response::Committed(_)) {
            return response;
        }
        self.undo = Some(UndoRecord {
            values,
            preamps: preamps_before,
            pointers: ScenePointers {
                undo: false,
                ..before
            },
            ramp: scene.ramp,
        });
        let pointers = ScenePointers {
            last: Some(id),
            next: self.show.scene_after(Some(id)),
            undo: true,
        };
        self.set_pointers(preamps, pointers, now, out)
    }

    /// The show's gain and pad of each preamp that `edits` change.
    fn preamps_before(&self, edits: &[Edit]) -> Vec<PreampSetting> {
        let mut before: Vec<PreampSetting> = Vec::new();
        for edit in edits {
            if let Edit::SetPreamp { preamp, .. } = edit
                && !before.iter().any(|setting| setting.preamp == *preamp)
                && let Ok(preamp) = self.show.preamp(*preamp)
            {
                before.push(PreampSetting {
                    preamp: preamp.id,
                    gain_db: preamp.values.gain_db,
                    pad: preamp.values.pad,
                });
            }
        }
        before
    }

    /// Takes back the last recall: a recall of the record's values, in
    /// every scope but the recall safes, then the pointers of the record.
    fn undo_recall(&mut self, now: Instant, out: &mut Vec<Outgoing>) -> Response {
        let Some(record) = self.undo.take() else {
            return Response::Failed(Failure::NothingToRecall);
        };
        let scene = Scene {
            id: SceneId::generate(),
            number: 0,
            name: String::new(),
            ramp: record.ramp,
            scope: RecallScope::everything(),
            values: record.values,
            notes: String::new(),
            locked: false,
            preamps: record.preamps,
        };
        let preamps = self.show.plan_preamp_recall(&scene);
        let (response, _) = self.recall(&scene, now, out);
        if !matches!(response, Response::Committed(_)) {
            return response;
        }
        self.set_pointers(preamps, record.pointers, now, out)
    }

    /// Commits the preamp edits of a recall and `pointers` as one
    /// transaction. The pointers are in it only if they differ from the
    /// show's.
    fn set_pointers(
        &mut self,
        mut edits: Vec<Edit>,
        pointers: ScenePointers,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        if pointers != self.show.pointers {
            edits.push(Edit::SetScenePointers(pointers));
        }
        if edits.is_empty() {
            Response::Committed(self.revision)
        } else {
            self.edits(edits, now, out, false)
        }
    }

    /// Before a commit of `edits`: if `candidate` no longer holds an object
    /// that the undo record names, adds the edit that clears the undo flag
    /// and returns true. The caller drops the record once the edits commit.
    pub(super) fn undo_lost(&self, candidate: &mut Show, edits: &mut Vec<Edit>) -> bool {
        let lost = self
            .undo
            .as_ref()
            .is_some_and(|record| !record.holds(candidate));
        if lost && candidate.pointers.undo {
            let pointers = ScenePointers {
                undo: false,
                ..candidate.pointers
            };
            candidate.pointers = pointers;
            edits.push(Edit::SetScenePointers(pointers));
        }
        lost
    }

    /// Runs the recall of `scene`. Returns the response and, for the undo
    /// record, the show's value of each parameter that the recall sets, as
    /// it was before.
    fn recall(
        &mut self,
        scene: &Scene,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> (Response, Vec<Setting>) {
        let mut current = self.show.clone();
        for (target, value) in self.ramps.values(now) {
            let _ = current.apply_sets(&[ParamSet {
                target,
                value: ParamValue::Number(value),
                ramp: None,
            }]);
        }
        // The model plan puts continuous values and mute-on at the start and
        // every other switch at the end.
        let mut recall = current.plan_recall(scene);
        // A scene can match the intermediate value but not the show's old target.
        let model_recall = self.show.plan_recall(scene);
        let planned = |recall: &RecallPlan, set: &ParamSet| {
            recall
                .start
                .iter()
                .chain(&recall.end)
                .any(|existing| existing.target == set.target)
        };
        for set in model_recall.start {
            if !planned(&recall, &set) {
                recall.start.push(set);
            }
        }
        for set in model_recall.end {
            if !planned(&recall, &set) {
                recall.end.push(set);
            }
        }
        let before = recall
            .start
            .iter()
            .chain(&recall.end)
            .filter_map(|set| {
                let (value, _) = self.show.param(&set.target).ok()?;
                Some(Setting {
                    target: set.target,
                    value,
                })
            })
            .collect();
        let mut start = recall.start;
        for setting in &scene.values {
            if self.show.in_scope(&setting.target, &scene.scope)
                && !self.show.in_scope(&setting.target, &self.show.safes)
                && self
                    .show
                    .param(&setting.target)
                    .is_ok_and(|(_, spec)| spec.accepts(setting.value))
            {
                // The endpoint may be due but not sent by a tick yet.
                if let Some(value) = self.ramps.value(&setting.target, now) {
                    self.queue_param(setting.target, ParamValue::Number(value), now);
                }
                self.cancel_target(&setting.target);
            }
        }
        if scene.ramp == Ramp::ZERO {
            start.extend(recall.end);
            return (self.sets(start, now, out), before);
        }
        let previous = start
            .iter()
            .map(|set| current.param(&set.target).ok().map(|(value, _)| value))
            .collect();
        let response = self.sets_from(start, previous, now, out);
        if !recall.end.is_empty() {
            self.recall_ends.push((
                now + Duration::from_millis(u64::from(scene.ramp.ms())),
                recall.end,
            ));
        }
        (response, before)
    }
}
