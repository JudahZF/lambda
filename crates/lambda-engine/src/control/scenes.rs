//! Scene requests: store, update, scope, safes, recall, Go, Next,
//! Previous, `SetNext` and Undo, and the undo record.
//!
//! A Go that names a scene recalls only that scene: when the next scene
//! is another one, it fails with `NotNext` and changes nothing.
//!
//! A recall (by `Recall` or `Go`, from any client, MIDI or OSC) is one
//! change ([`EngineControl::run_recall`]): the edits of its preamp gain and
//! pad (`Show::plan_preamp_recall`), strip names and colours
//! (`Show::plan_name_recall`) and DCA and mute group membership
//! (`Show::plan_member_recall`), then one `SetScenePointers` edit (the
//! scene is the last scene, the scene after it the next scene, and `undo`
//! is set), with the parameter sets that change at the start. The engine
//! checks and admits it as a whole, also the tap changes of its end, and
//! commits it, or changes nothing. Only then does it keep the undo record:
//! in memory, the values that the recall changed as they were just before
//! it, and the pointers before it. Undo is a recall of that record on the
//! same path, over the scene's ramp time. One level: a new recall replaces
//! the record, and a committed Undo uses it up.
//!
//! Each strip whose membership changes glides to its new acting fader over
//! the ramp (`groups::Glides`). A name edit reaches every client as any
//! remote rename does: a name field that the operator types in keeps its
//! text until it commits.
//!
//! The end of a ramped recall ([`EngineControl::end_recall`]) applies what
//! still holds. A value that the show no longer accepts, or a tap change
//! whose new plan the engine no longer admits, stays as it is and goes to
//! the recall fault of the host report; the pointers keep the scene.
//!
//! The state of a recall outside the show (the ends that wait, the glides
//! and mute holds, the undo record) goes by reference with the delta of
//! each change that starts or ends a recall, with a whole show and with a
//! subscription's answer ([`EngineControl::recall_state`], made in
//! `commit`). An engine that follows takes it in
//! place of its own, so it can finish a running recall and undo the last
//! one when it takes over (architecture section 8.8, "Recalls").
//!
//! Store and Update write a new body to the engine's store; a recall reads
//! the body from there (architecture section 6, "Scenes by reference").

use std::collections::HashSet;
use std::time::{Duration, Instant};

use lambda_model::{
    ChannelParam, CueId, Edit, MidiAction, ModelError, ObjectRef, ParamRef, ParamSet, ParamValue,
    PreampSetting, Ramp, RecallPlan, RecallScope, Scene, SceneContent, SceneId, ScenePointers,
    SceneReader, Setting, Show, SoftKeyAction, Stored, StripRef,
};
use lambda_protocol::{
    Failure, GoGuard, PendingEnd, RecallFault, RecallState, Response, SceneRequest, UndoRecord,
    go_scene,
};

use super::{EngineControl, Outgoing, groups};

/// The end of a ramped recall: the sets that change when its ramp ends.
#[derive(Clone, Debug)]
pub(super) struct RecallEnd {
    /// When the ramp ends.
    pub(super) at: Instant,
    /// The recalled scene; `None` for the undo of a recall.
    pub(super) scene: Option<SceneId>,
    pub(super) sets: Vec<ParamSet>,
}

/// The strips that `edits` move between groups (`members`), or rename or
/// colour, each once, in edit order.
fn edited_strips(edits: &[Edit], members: bool) -> Vec<StripRef> {
    let mut strips = Vec::new();
    for edit in edits {
        let strip = match edit {
            Edit::SetMember { strip, .. } if members => strip,
            Edit::RenameStrip { strip, .. } | Edit::SetColour { strip, .. } if !members => strip,
            _ => continue,
        };
        if !strips.contains(strip) {
            strips.push(*strip);
        }
    }
    strips
}

/// True if `show` still holds every object that the undo record names.
fn record_holds(record: &UndoRecord, show: &Show) -> bool {
    let pointers = record.pointers;
    let scenes = [pointers.last, pointers.next];
    let strips = (record.names.iter().map(|setting| setting.strip))
        .chain(record.members.iter().map(|setting| setting.strip));
    let lookup = show.lookup();
    (record.values.iter()).all(|setting| lookup.param(&setting.target).is_ok())
        && (record.preamps.iter()).all(|setting| show.preamp(setting.preamp).is_ok())
        && { strips }.all(|strip| show.strip(strip).is_ok())
        && (scenes.into_iter().flatten()).all(|id| show.scene(id).is_ok())
        && pointers.list.is_none_or(|id| {
            show.cue_list(id).is_ok_and(|list| {
                [pointers.cue, pointers.last_cue]
                    .into_iter()
                    .flatten()
                    .all(|cue| list.cue(cue).is_some())
            })
        })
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
                let content = self.show.capture_content(&scope);
                match content.write(&mut self.states) {
                    Ok(body) => Edit::PutScene(Scene::new(id, number, name, ramp, scope, body)),
                    Err(error) => return self.invalid(error),
                }
            }
            SceneRequest::Update(id) => {
                let scene = match self.show.scene(id) {
                    Ok(scene) => scene.clone(),
                    Err(error) => return self.invalid(error),
                };
                let content = self.show.capture_content(&scene.scope);
                match content.write(&mut self.states) {
                    Ok((body, counts)) => Edit::PutScene(Scene {
                        body,
                        counts,
                        stored: Some(Stored::of(&scene.scope)),
                        ..scene
                    }),
                    Err(error) => return self.invalid(error),
                }
            }
            SceneRequest::Scope { scene, scope } => {
                let mut scene = match self.show.scene(scene) {
                    Ok(scene) => scene.clone(),
                    Err(error) => return self.invalid(error),
                };
                // The body keeps what it held: a scene from before the
                // record of it held its scope.
                scene.stored = Some(scene.stored().into_owned());
                scene.scope = scope;
                Edit::PutScene(scene)
            }
            SceneRequest::Safes(safes) => Edit::SetSafes(safes),
            SceneRequest::Recall(id) => return self.recall_scene(id, false, now, out),
            SceneRequest::Go(expected) => {
                let guard = expected.map_or(GoGuard::None, GoGuard::Scene);
                return match go_scene(&self.show, guard) {
                    Ok(id) => self.recall_scene(id, true, now, out),
                    Err(failure) => Response::Failed(failure),
                };
            }
            SceneRequest::GoCue { list, cue, scene } => {
                return match go_scene(&self.show, GoGuard::Cue(list, cue, scene)) {
                    Ok(id) => self.recall_scene(id, true, now, out),
                    Err(failure) => Response::Failed(failure),
                };
            }
            SceneRequest::Next => Edit::SetScenePointers(self.show.next_pointers()),
            SceneRequest::Previous => Edit::SetScenePointers(self.show.previous_pointers()),
            SceneRequest::SetNext(next) => match self.show.set_next_pointers(next) {
                Some(pointers) => Edit::SetScenePointers(pointers),
                None => return Response::Failed(Failure::NotInList),
            },
            SceneRequest::SetNextCue(cue) => match self.show.set_next_cue_pointers(cue) {
                Some(pointers) => Edit::SetScenePointers(pointers),
                None => return Response::Failed(Failure::NotInList),
            },
            SceneRequest::ActivateList(list) => match self.show.activate_pointers(list) {
                Ok(pointers) => Edit::SetScenePointers(pointers),
                Err(error) => return self.invalid(error),
            },
            SceneRequest::Undo => return self.undo_recall(now, out),
            SceneRequest::CopyScope { from, to } => {
                return match self.show.copy_scope_edits(from, &to) {
                    Ok(edits) if edits.is_empty() => Response::Committed(self.revision),
                    Ok(edits) => self.edits(edits, now, out),
                    Err(error) => self.invalid(error),
                };
            }
            SceneRequest::Capture(capture) => return self.capture_now(capture, now, out),
        };
        if edit == Edit::SetScenePointers(pointers) {
            return Response::Done;
        }
        self.edits(vec![edit], now, out)
    }

    /// Recalls the scene `id` (by Go: `go`), moves the pointers
    /// (`Show::recall_pointers`: in number order, or along the active cue
    /// list) and keeps the undo record. The scene's set actions commit in
    /// the recall's change, out of the undo record; its sends queue after.
    fn recall_scene(
        &mut self,
        id: SceneId,
        go: bool,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let scene = match self.show.scene(id) {
            Ok(scene) => scene.clone(),
            Err(error) => return self.invalid(error),
        };
        let content = match SceneReader::new(&self.states).content(&scene) {
            Ok(content) => content,
            Err(error) => return self.invalid(error),
        };
        let edits = self.structure_recall(&scene, &content);
        let record = UndoRecord {
            values: Vec::new(),
            preamps: self.preamps_before(&edits),
            names: (edited_strips(&edits, false).into_iter())
                .filter_map(|strip| self.show.name_setting(strip))
                .collect(),
            members: (edited_strips(&edits, true).into_iter())
                .filter_map(|strip| self.show.member_setting(strip))
                .collect(),
            pointers: ScenePointers {
                undo: false,
                ..self.show.pointers
            },
            ramp: scene.ramp,
        };
        let pointers = self.show.recall_pointers(id, go);
        let recall = (&scene, Some(id), &content);
        match self.run_recall(recall, edits, pointers, Some(record), now, out) {
            Ok(()) => self.run_actions(&scene),
            Err(response) => response,
        }
    }

    /// The edits of a recall of `scene` with the body `content`: preamp
    /// gain and pad, strip names and colours, then DCA and mute group
    /// membership.
    fn structure_recall(&self, scene: &Scene, content: &SceneContent) -> Vec<Edit> {
        let mut edits = self.show.plan_preamp_recall(scene, content);
        edits.extend(self.show.plan_name_recall(scene, content));
        edits.extend(self.show.plan_member_recall(scene, content));
        edits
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
    /// every scope but the recall safes, with the pointers of the record.
    /// A refused Undo keeps the record.
    fn undo_recall(&mut self, now: Instant, out: &mut Vec<Outgoing>) -> Response {
        let Some(record) = &self.undo else {
            return Response::Failed(Failure::NothingToRecall);
        };
        let content = SceneContent {
            values: record.values.clone(),
            preamps: record.preamps.clone(),
            names: record.names.clone(),
            members: record.members.clone(),
        };
        let scene = Scene::new(
            SceneId::generate(),
            0,
            "",
            record.ramp,
            RecallScope::whole(),
            (lambda_model::StateRef::default(), content.counts()),
        );
        let pointers = record.pointers;
        let edits = self.structure_recall(&scene, &content);
        match self.run_recall((&scene, None, &content), edits, pointers, None, now, out) {
            Ok(()) => Response::Committed(self.revision),
            Err(response) => response,
        }
    }

    /// Runs the recall of `scene` (`id`; `None` for an undo) with the body
    /// `content` as one change: `edits` (preamps, names, membership) and
    /// `pointers`, with the sets that change at the start. A ramped recall
    /// whose end changes a tap that needs a new plan is admitted at the
    /// start with the show after its end. The undo record after the recall
    /// is `undo` (none after an undo) with, for each parameter that the
    /// recall sets, the show's value before it. A refusal changes nothing:
    /// no value, pointer, ramp, glide, hold, waiting switch or undo record.
    ///
    /// The edits and the sets commit through [`EngineControl::change`],
    /// the path of `Request::Changes`, as one revision
    /// (`Change::Combined`). Its delta names the recall state after it
    /// ([`EngineControl::recall_state`]), so an engine that follows can
    /// finish the recall.
    fn run_recall(
        &mut self,
        (scene, id, content): (&Scene, Option<SceneId>, &SceneContent),
        mut edits: Vec<Edit>,
        pointers: ScenePointers,
        mut undo: Option<UndoRecord>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Result<(), Response> {
        let RecallPlan {
            mut start, mut end, ..
        } = self.plan_values(scene, content, now);
        // What the actions govern leaves the scene's own values first: the
        // actions decide it, at the start, and the undo record leaves it out.
        // An earlier recall's pending end of it ends too.
        let governed = self.governed(scene);
        start.retain(|set| !governed.contains(&set.target));
        end.retain(|set| !governed.contains(&set.target));
        if let Some(record) = &mut undo {
            // A value that the show does not know (a plug-in value that it
            // does not hold) has no undo value and no ramp start.
            record.values = (start.iter().chain(&end))
                .filter_map(|set| {
                    Some(Setting {
                        target: set.target,
                        value: self.show.known_value(&set.target)?,
                    })
                })
                .collect();
        }
        if scene.ramp == Ramp::ZERO {
            start.append(&mut end);
        }
        // The scene's set actions run in order on the show before the
        // recall with the scene's start values (an action changes the
        // commit where it differs from the show before), with the gang
        // fan-out and the solo rule that a client's set gets, and commit
        // with the recall at its start, so no value that an action changes
        // is heard first.
        if !scene.actions.is_empty() {
            let mut candidate = self.show.clone();
            let staged =
                (candidate.apply_in_place(&edits)).and_then(|()| candidate.apply_sets(&start));
            if staged.is_ok() {
                let mut actions = candidate.scene_action_values(scene);
                // A safe target is the action's own to skip, with its gang
                // fan-out and solo rule.
                actions.retain(|set| !self.show.in_scope(&set.target, &self.show.safes));
                actions.extend(candidate.gang_sets(&actions));
                actions.extend(candidate.solo_rule(&actions));
                // No recall changes a recall-safe target: nor does an
                // action, its gang fan-out or the solo rule.
                actions.retain(|set| {
                    self.show.known_value(&set.target) != Some(set.value)
                        && !self.show.in_scope(&set.target, &self.show.safes)
                });
                start.extend(actions);
            }
        }
        self.admit_end(&edits, &start, &end, now)?;
        // Every recall commits its pointers, also when they stay, so each
        // client sees each recall and the start of its ramp.
        edits.push(Edit::SetScenePointers(pointers));
        let ended = self.ended_targets(scene, content, &start, now);
        // What a refusal puts back.
        let kept = (
            self.recall_ends.clone(),
            self.glides.clone(),
            self.undo.clone(),
        );
        let released = if scene.ramp == Ramp::ZERO {
            self.cut_glides(scene, content, &start, &edits)
        } else {
            let stored = self.stored_faders(scene, content);
            self.start_glides(&edits, &start, &end, &stored, scene.ramp, now)
        };
        // The queue after the recall, before its commit: the commit makes
        // the recall state of its delta from it.
        let started: HashSet<ParamRef> = start.iter().map(|set| set.target).collect();
        for old in &mut self.recall_ends {
            old.sets.retain(|set| {
                !started.contains(&set.target)
                    && !ended.contains(&set.target)
                    && !governed.contains(&set.target)
            });
        }
        self.recall_ends.retain(|old| !old.sets.is_empty());
        if !end.is_empty() {
            self.recall_ends.push(RecallEnd {
                at: now + Duration::from_millis(u64::from(scene.ramp.ms())),
                scene: id,
                sets: end,
            });
        }
        self.undo = undo;
        self.recall_changed = true;
        let response = self.change(edits, start, now, out, super::Source::Engine);
        self.recall_changed = false;
        if !matches!(response, Response::Committed(_)) {
            (self.recall_ends, self.glides, self.undo) = kept;
            return Err(response);
        }
        // A fault that the host has not shown yet stays for it; a new one
        // joins it (`record_fault`).
        if self.fault_published {
            self.recall_fault = None;
        }
        // What a scene's action sets is the scene's: no client holds it,
        // so no disconnect releases it.
        self.soloists
            .retain(|&(cue, strip), _| !governed.contains(&ParamRef::solo(cue, strip)));
        self.released
            .retain(|&(cue, strip)| !governed.contains(&ParamRef::solo(cue, strip)));
        self.end_targets(&ended, now);
        self.send_acting(&released, now);
        Ok(())
    }

    /// The targets that the actions of `scene` govern, on the show before
    /// the recall, whatever their values: each set-to action's parameter
    /// and its gang mates for the linked control, the channels that "all
    /// to a side" switches ([`Show::switches_to`]), and every solo for a
    /// solo action (the solo rule).
    pub(super) fn governed(&self, scene: &Scene) -> HashSet<ParamRef> {
        let show = &self.show;
        let mut governed = HashSet::new();
        for action in &scene.actions {
            match *action {
                // A safe target governs nothing: the action skips it, and
                // its gang fan-out with it.
                SoftKeyAction::Control(MidiAction::SetTo { target, .. })
                    if !show.in_scope(&target, &show.safes) =>
                {
                    governed.insert(target);
                    governed.extend(show.gang_targets(&target));
                }
                SoftKeyAction::AllSources(side) => governed.extend(
                    (show.channels.iter())
                        .filter(|channel| show.switches_to(channel, side))
                        .map(|channel| ParamRef::Channel(channel.id, ChannelParam::Source)),
                ),
                _ => {}
            }
            // Clear solo governs every solo; a solo action its own, and the
            // other solos of its cue bus when it turns a solo on there in
            // "One solo" mode (the solo rule).
            let bus = match *action {
                SoftKeyAction::ClearSolo => Some(CueId::ALL.to_vec()),
                SoftKeyAction::Control(MidiAction::SetTo {
                    target,
                    value: ParamValue::Solo(solo),
                }) => (target.solo_strip())
                    .filter(|&(cue, _)| {
                        solo != lambda_model::Solo::Off
                            && show.cue_bus(cue).solo_mode == lambda_model::SoloMode::Exclusive
                    })
                    .map(|(cue, _)| vec![cue]),
                _ => None,
            };
            for cue in bus.into_iter().flatten() {
                for strip in show.strips().map(lambda_model::Strip::strip_ref) {
                    governed.insert(ParamRef::solo(cue, strip));
                }
            }
        }
        // A recall-safe target is not the actions' to touch: they cancel
        // nothing of it, as they set nothing of it.
        governed.retain(|target| !show.in_scope(target, &show.safes));
        governed
    }

    /// The value sets of a recall of `scene` with the body `content`. The
    /// model plans against the show with each running ramp at its value
    /// now. A stored value that a running ramp passes now, but that is not
    /// the ramp's target, is planned against the show, so that the ramp
    /// ends there. The model's fade rule counts the membership after the
    /// recall.
    fn plan_values(&self, scene: &Scene, content: &SceneContent, now: Instant) -> RecallPlan {
        let running: Vec<(ParamRef, f32)> = self.ramps.values(now).collect();
        if running.is_empty() {
            return self.show.plan_recall(scene, content);
        }
        let mut current = self.show.clone();
        for &(target, value) in &running {
            let _ = current.apply_sets(&[ParamSet {
                target,
                value: ParamValue::Number(value),
                ramp: None,
            }]);
        }
        let mut recall = current.plan_recall(scene, content);
        // Only a running ramp's target can be current now but not in the
        // show, so only those go to the second plan.
        let planned: HashSet<ParamRef> = (recall.start.iter().chain(&recall.end))
            .map(|set| set.target)
            .collect();
        let missing: HashSet<ParamRef> = (running.into_iter())
            .map(|(target, _)| target)
            .filter(|target| !planned.contains(target))
            .collect();
        if !missing.is_empty() {
            let values = (content.values.iter())
                .filter(|setting| missing.contains(&setting.target))
                .copied()
                .collect();
            let model = self.show.plan_recall(
                scene,
                &SceneContent {
                    values,
                    ..SceneContent::default()
                },
            );
            recall.start.extend(model.start);
            recall.end.extend(model.end);
        }
        recall
    }

    /// Admits, at the start of a ramped recall, the show after its end
    /// when an end set changes a tap that needs a new plan: so the end
    /// cannot be refused unless the show changes during the ramp.
    fn admit_end(
        &mut self,
        edits: &[Edit],
        start: &[ParamSet],
        end: &[ParamSet],
        now: Instant,
    ) -> Result<(), Response> {
        let retaps: Vec<ObjectRef> = (end.iter())
            .filter(|set| self.retaps(set))
            .filter_map(|set| Self::retapped(set).map(ObjectRef::from))
            .collect();
        if retaps.is_empty() {
            return Ok(());
        }
        let mut after = self.show.clone();
        (after.apply_in_place(edits))
            .and_then(|()| after.apply_sets(start))
            .map_err(|error| self.invalid(error))?;
        // An over-budget start can lower the ceiling for the end. Check
        // against the plan that will actually be running after the start.
        let mut ceiling = self.admission.bound_ns;
        if ceiling > self.admission.budget_ns
            && (edits.iter().any(super::needs_plan) || start.iter().any(|set| self.retaps(set)))
            && let Some((_, _, admission)) = self
                .admit(&after, &retaps, now, ceiling)
                .map_err(|reasons| self.rejected(reasons))?
        {
            ceiling = admission.bound_ns;
        }
        after.apply_sets(end).map_err(|error| self.invalid(error))?;
        self.admit(&after, &retaps, now, ceiling)
            .map(drop)
            .map_err(|reasons| self.rejected(reasons))
    }

    /// Before a recall over `ramp` commits `edits` and `start`, with `end`
    /// at the end: each strip whose membership the edits change glides
    /// from its acting fader just before them, and each strip whose mute
    /// the recall must keep for the ramp ([`Show::mute_holds`]) holds it.
    /// A glide that runs on starts from where it is now. The holds of an
    /// earlier recall end: the new ones start from the mute that they kept.
    /// Returns the strips whose hold ended, for the caller to send their
    /// mute once the recall commits.
    fn start_glides(
        &mut self,
        edits: &[Edit],
        start: &[ParamSet],
        end: &[ParamSet],
        stored: &[ParamSet],
        ramp: Ramp,
        now: Instant,
    ) -> Vec<StripRef> {
        let heard = |strip| {
            let muted = ParamValue::Switch(self.show.acting_mute(strip));
            let target = groups::gain_param(strip, false);
            self.glides.apply(&target, muted, now) == ParamValue::Switch(true)
        };
        let holds = if ramp == Ramp::ZERO {
            Vec::new()
        } else {
            self.show.mute_holds(edits, start, end, &heard)
        };
        let released = self.glides.release();
        if ramp == Ramp::ZERO {
            return released;
        }
        let length = Duration::from_millis(u64::from(ramp.ms()));
        let mut gliding = edited_strips(edits, true);
        // A glide belongs to the recall that started it: a later recall that
        // sets the strip's level starts it again from where it is now, over
        // its own ramp, so it ends with that ramp and steps nothing; also
        // when its stored level holds already (`stored`: no set for it).
        let mut leveled = groups::leveled(&self.show, start);
        leveled.extend(groups::leveled(&self.show, stored));
        let again: Vec<StripRef> = (self.glides.faders())
            .filter(|strip| leveled.contains(strip) && !gliding.contains(strip))
            .collect();
        gliding.extend(again);
        let strips = (gliding.iter().copied())
            .chain(holds.iter().map(|&(strip, _)| strip))
            .collect::<HashSet<_>>();
        for strip in strips {
            let from = gliding.contains(&strip).then(|| {
                let current = |show: &Show, target: &ParamRef| self.current(show, target, now);
                let acting = groups::acting_fader(&self.show, strip, &current);
                let fader = groups::gain_param(strip, true);
                match self.glides.apply(&fader, ParamValue::Number(acting), now) {
                    ParamValue::Number(from) => from,
                    _ => acting,
                }
            });
            let hold = (holds.iter()).find_map(|&(held, muted)| (held == strip).then_some(muted));
            self.glides.start(strip, from, hold, length, now);
        }
        released
    }

    /// Before a cut of `scene` (the body `content`) commits `start` and
    /// `edits`: every hold ends, and so does the glide of each strip whose
    /// fader, membership or holding DCA's fader the scene stores (in its
    /// scope, out of the safes), also where the stored value holds already
    /// and the recall sets nothing. Returns the strips, for the caller to
    /// send their acting values once the cut commits.
    /// The faders (of a strip or a DCA) that `scene` stores in its body
    /// `content`, in its scope and out of the safes: a recall sets them,
    /// also where the planner emits no set as the value holds already.
    fn stored_faders(&self, scene: &Scene, content: &SceneContent) -> Vec<ParamSet> {
        let lookup = self.show.lookup();
        (content.values.iter())
            .filter(|setting| {
                let target = setting.target;
                matches!(
                    target,
                    ParamRef::Channel(_, ChannelParam::Fader)
                        | ParamRef::Bus(_, lambda_model::BusParam::Fader)
                        | ParamRef::DcaFader(_)
                ) && lookup.in_scope(&target, &scene.scope)
                    && !lookup.in_scope(&target, &self.show.safes)
            })
            .map(|setting| ParamSet {
                target: setting.target,
                value: setting.value,
                ramp: None,
            })
            .collect()
    }

    fn cut_glides(
        &mut self,
        scene: &Scene,
        content: &SceneContent,
        start: &[ParamSet],
        edits: &[Edit],
    ) -> Vec<StripRef> {
        let mut faders = self.stored_faders(scene, content);
        faders.extend_from_slice(start);
        let mut members = edited_strips(edits, true);
        members.extend(
            (content.members.iter())
                .map(|setting| setting.strip)
                .filter(|strip| {
                    scene
                        .scope
                        .contains(*strip, lambda_model::ParamGroup::Membership)
                        && !self
                            .show
                            .safes
                            .contains(*strip, lambda_model::ParamGroup::Membership)
                }),
        );
        let mut released = self.glides.release();
        released.extend(self.glides.end_faders(&self.show, &faders));
        for strip in members {
            self.glides.cancel(strip);
            released.push(strip);
        }
        released
    }

    /// The targets of `scene` (with the body `content`) whose running
    /// ramp or waiting switch a recall that sets `start` ends too: every
    /// other value of the scene, as the sets take over their own targets.
    fn ended_targets(
        &self,
        scene: &Scene,
        content: &SceneContent,
        start: &[ParamSet],
        now: Instant,
    ) -> HashSet<ParamRef> {
        let started: HashSet<ParamRef> = start.iter().map(|set| set.target).collect();
        // Only the running ramps and the waiting switches are checked
        // against the scope: a body holds thousands of values.
        let waiting: HashSet<ParamRef> = (self.ramps.values(now).map(|(target, _)| target))
            .chain((self.recall_ends.iter()).flat_map(|end| end.sets.iter().map(|set| set.target)))
            .filter(|target| !started.contains(target))
            .collect();
        if waiting.is_empty() {
            return waiting;
        }
        let lookup = self.show.lookup();
        (content.values.iter())
            .filter(|setting| {
                let target = setting.target;
                waiting.contains(&target)
                    && lookup.in_scope(&target, &scene.scope)
                    && !lookup.in_scope(&target, &self.show.safes)
                    && (lookup.param(&target)).is_ok_and(|(_, spec)| spec.accepts(setting.value))
            })
            .map(|setting| setting.target)
            .collect()
    }

    /// Ends the running ramps of `ended` (their waiting switches went
    /// before the commit).
    fn end_targets(&mut self, ended: &HashSet<ParamRef>, now: Instant) {
        let running: Vec<(ParamRef, f32)> = (self.ramps.values(now))
            .filter(|(target, _)| ended.contains(target))
            .collect();
        for (target, value) in running {
            // The endpoint may be due but not sent by a tick yet.
            self.queue_param(target, ParamValue::Number(value), now);
            self.ramps.cancel(&target);
        }
    }

    /// Applies the end of a ramped recall. A set whose object is gone is
    /// dropped. The sets that need no new plan go apart from the tap
    /// changes that need one, so a refused plan keeps the others. A set
    /// that the show no longer accepts, or that is refused, goes to the
    /// recall fault, which names the scene; the pointers keep it.
    pub(super) fn end_recall(&mut self, end: RecallEnd, now: Instant, out: &mut Vec<Outgoing>) {
        let mut failed = Vec::new();
        let (mut plain, mut replans) = (Vec::new(), Vec::new());
        for set in end.sets {
            // Virtual soundcheck: a source keeps the operator's choice.
            if self.show.soundcheck_holds(&set.target) {
                failed.push(set);
            } else if self.show.check_set(&set).is_ok() {
                if self.retaps(&set) {
                    replans.push(set);
                } else {
                    plain.push(set);
                }
            } else if self.show.param(&set.target).is_ok() {
                failed.push(set);
            }
        }
        let mut committed = false;
        for sets in [plain, replans] {
            if sets.is_empty() {
                continue;
            }
            // The delta of the end names what still waits.
            self.recall_changed = true;
            let response = self.sets(sets.clone(), now, out);
            self.recall_changed = false;
            if matches!(response, Response::Committed(_)) {
                committed = true;
            } else {
                failed.extend(sets);
            }
        }
        // An end that set nothing still ends here, and must end on the
        // engine that follows.
        if !committed {
            self.publish_recall(now, out);
        }
        if !failed.is_empty() {
            self.record_fault(RecallFault {
                scene: end.scene,
                sets: failed,
                unsent: Vec::new(),
            });
        }
    }

    /// Virtual soundcheck, apart from the recall staging above: at Start,
    /// the waiting source switches of a ramped recall from before the mode
    /// go, so none fires during it. The recall fault names them, so the
    /// notice says what did not switch.
    pub(super) fn drop_waiting_sources(&mut self, now: Instant, out: &mut Vec<Outgoing>) {
        let show = &self.show;
        let mut dropped = Vec::new();
        let mut scene = None;
        for end in &mut self.recall_ends {
            end.sets.retain(|set| {
                let held = show.soundcheck_holds(&set.target);
                if held {
                    dropped.push(*set);
                    scene = end.scene;
                }
                !held
            });
        }
        self.recall_ends.retain(|end| !end.sets.is_empty());
        if !dropped.is_empty() {
            self.record_fault(RecallFault {
                scene,
                sets: dropped,
                unsent: Vec::new(),
            });
            self.publish_recall(now, out);
        }
    }

    /// Commits no value, with the recall state now in its delta: so an
    /// engine that follows drops a recall end that went with no set here
    /// (all of it failed, or a virtual soundcheck dropped it).
    fn publish_recall(&mut self, now: Instant, out: &mut Vec<Outgoing>) {
        let Ok(fits) = self.guard(&super::After::Values(&[]), Vec::new) else {
            return;
        };
        self.recall_changed = true;
        self.commit(fits, lambda_model::Change::Sets(Vec::new()), now, out);
        self.recall_changed = false;
    }

    /// What the engine keeps of its recalls outside the show, as it is at
    /// `now` (architecture section 8.8, "Recalls"): the one place where the
    /// state for the wire is made. The running ramps go only with a whole
    /// show (`ramps`): a delta's sets bring their own.
    pub(super) fn recall_state(&self, now: Instant, ramps: bool) -> RecallState {
        RecallState {
            ends: (self.recall_ends.iter())
                .map(|end| PendingEnd {
                    scene: end.scene,
                    left_ms: groups::millis(end.at.saturating_duration_since(now)),
                    sets: end.sets.clone(),
                })
                .collect(),
            glides: self.glides.state(now),
            undo: self.undo.clone(),
            ramps: if ramps {
                self.ramps.state(now)
            } else {
                Vec::new()
            },
        }
    }

    /// Takes the recall state of the engine in control, which it made at
    /// `at`, in place of this engine's own; its running ramps too, when it
    /// came with a whole show (`ramps`).
    pub(super) fn take_recall_state(&mut self, state: &RecallState, at: Instant, ramps: bool) {
        self.recall_ends = (state.ends.iter())
            .map(|end| RecallEnd {
                at: at + Duration::from_millis(u64::from(end.left_ms)),
                scene: end.scene,
                sets: end.sets.clone(),
            })
            .collect();
        self.glides.take(&state.glides, at);
        self.undo.clone_from(&state.undo);
        if ramps {
            self.ramps = super::Ramps::of(&state.ramps, at);
        }
    }

    /// The one writer of the acting state of the running ramps, glides and
    /// holds: onto `show` (the ramps' values now, as a new plan starts from
    /// them), and as plan values (each ramping target, then the fader and
    /// mute of each gliding or holding strip), before the glides act on
    /// them ([`groups::Glides::apply`]). [`EngineControl::admit`] puts them,
    /// through the glides, into each plan that it builds: so a plan that
    /// installs during a ramp, or with a whole show, starts from them.
    pub(super) fn write_acting(
        &self,
        show: &mut Show,
        now: Instant,
    ) -> Vec<(ParamRef, ParamValue)> {
        let running: Vec<(ParamRef, f32)> = self.ramps.values(now).collect();
        for &(target, value) in &running {
            let _ = show.apply_sets(&[ParamSet {
                target,
                value: ParamValue::Number(value),
                ramp: None,
            }]);
        }
        let current = |show: &Show, target: &ParamRef| self.current(show, target, now);
        let mut values = Vec::new();
        for (target, value) in running {
            let value = ParamValue::Number(value);
            values.extend(groups::dsp_targets(
                show,
                target,
                value,
                self.talker_cue(),
                current,
            ));
        }
        for strip in self.glides.strips() {
            let fader = groups::acting_fader(show, strip, &current);
            values.push((groups::gain_param(strip, true), ParamValue::Number(fader)));
            let muted = ParamValue::Switch(show.acting_mute(strip));
            values.push((groups::gain_param(strip, false), muted));
        }
        values
    }

    /// Turns each `Edit::UpdateFxInScenes` into the `PutScene` edits of its
    /// result, computed from the show before the change, with the new
    /// bodies in the store: so no client and no follower needs a body to
    /// apply the delta. In a `transaction` (a client's or a followed
    /// change), checks the body of every other `PutScene` that names a
    /// body that its scene does not hold yet ([`SceneReader::checked`]): a
    /// client may name only a body that the engine has, with its counts.
    /// The engine's own Store and Update need no check.
    pub(super) fn scene_edits(
        &mut self,
        edits: Vec<Edit>,
        transaction: bool,
    ) -> Result<Vec<Edit>, Response> {
        let scenes =
            |edit: &Edit| matches!(edit, Edit::PutScene(_) | Edit::UpdateFxInScenes { .. });
        if !edits.iter().any(scenes) {
            return Ok(edits);
        }
        let mut expanded = Vec::with_capacity(edits.len());
        for edit in edits {
            match edit {
                Edit::UpdateFxInScenes { fx, scenes } => {
                    let puts = self.show.update_fx_edits(fx, &scenes, &mut self.states);
                    expanded.extend(puts.map_err(|error| self.invalid(error))?);
                }
                Edit::PutScene(scene) => {
                    let known = (self.show.scene(scene.id))
                        .is_ok_and(|old| (old.body, old.counts) == (scene.body, scene.counts));
                    if transaction && !known {
                        SceneReader::new(&self.states)
                            .checked(&scene)
                            .map_err(|error| self.invalid(error))?;
                    }
                    expanded.push(Edit::PutScene(scene));
                }
                other => expanded.push(other),
            }
        }
        Ok(expanded)
    }

    /// The scene data of `candidate`, every body and table once, is within
    /// [`lambda_model::MAX_SHOW_SCENE_BYTES`].
    pub(super) fn check_scene_bytes(&self, candidate: &Show) -> Result<(), ModelError> {
        let bodies = candidate.scenes.iter().map(|scene| scene.body);
        lambda_model::scene_data_names(&self.states, bodies).map(drop)
    }

    /// Before a commit of `edits`: if `candidate` no longer holds an object
    /// that the undo record names, adds the edit that clears the undo flag
    /// and returns true. The caller drops the record once the edits commit.
    pub(super) fn undo_lost(&self, candidate: &mut Show, edits: &mut Vec<Edit>) -> bool {
        let lost = self
            .undo
            .as_ref()
            .is_some_and(|record| !record_holds(record, candidate));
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
}
