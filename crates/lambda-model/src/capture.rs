//! Captures of part of the mix into stored scenes: Capture of a group or
//! a strip row into one scene, Update across scenes (absolute or relative)
//! and Update FX in scenes ([`Capture`]), and Copy scope.
//!
//! A capture writes a new body for each scene and keeps every value that
//! it does not name. It does not change a scope. Only the engine runs it,
//! as it makes bodies; it needs no show, so it runs on the storage thread.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use minicbor::{Decode, Encode};

use crate::edit::Edit;
use crate::error::ModelError;
use crate::fx::StateRef;
use crate::id::{FxId, SceneId, StripRef};
use crate::param::{
    BusParam, ChannelParam, ParamGroup, ParamRef, ParamValue, SendParam, ValueSpec,
};
use crate::preamp::PreampSetting;
use crate::scene::{
    Body, GroupSet, MemberSetting, NameSetting, RecallScope, Scene, SceneContent, SceneCounts,
    SceneStore, ScopeRule, Setting, Stored, StripSet, put,
};
use crate::show::Show;
use crate::strip::Strip;

/// Which scenes a scene tool acts on. CDDL `scene-set`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum SceneSet {
    /// Every scene.
    #[n(0)]
    All,
    /// The scenes whose numbers are from `first` to `last`, both in.
    #[n(1)]
    Numbers {
        /// The lowest number.
        #[n(0)]
        first: u16,
        /// The highest number.
        #[n(1)]
        last: u16,
    },
    /// The listed scenes.
    #[n(2)]
    Only(#[n(0)] Vec<SceneId>),
}

impl Show {
    /// The scenes of `set` in number order, locked scenes too.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for a listed scene that does not exist.
    pub fn scene_set(&self, set: &SceneSet) -> Result<Vec<&Scene>, ModelError> {
        let mut scenes: Vec<&Scene> = match set {
            SceneSet::All => self.scenes.iter().collect(),
            SceneSet::Numbers { first, last } => (self.scenes.iter())
                .filter(|scene| (*first..=*last).contains(&scene.number))
                .collect(),
            SceneSet::Only(ids) => ids
                .iter()
                .map(|id| self.scene(*id))
                .collect::<Result<_, _>>()?,
        };
        scenes.sort_by_key(|scene| scene.number);
        scenes.dedup_by_key(|scene| scene.id);
        Ok(scenes)
    }

    /// The scenes that a capture into `set` writes: a range or every scene
    /// skips the locked scenes, and a list refuses a locked one.
    ///
    /// # Errors
    ///
    /// As [`Show::scene_set`], and [`ModelError::SceneLocked`].
    pub fn capture_scenes(&self, set: &SceneSet) -> Result<Vec<Scene>, ModelError> {
        let scenes = self.scene_set(set)?;
        if let (SceneSet::Only(_), Some(locked)) = (set, scenes.iter().find(|s| s.locked)) {
            return Err(ModelError::SceneLocked(locked.id));
        }
        Ok(scenes.into_iter().filter(|s| !s.locked).cloned().collect())
    }

    /// The `PutScene` edits that copy the scope of `from` to each scene of
    /// `set` but `from` and the locked scenes. Their bodies do not change,
    /// so each keeps what it stored ([`Scene::stored`]).
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for `from` or a listed scene.
    pub fn copy_scope_edits(&self, from: SceneId, set: &SceneSet) -> Result<Vec<Edit>, ModelError> {
        let scope = &self.scene(from)?.scope;
        Ok((self.scene_set(set)?.into_iter())
            .filter(|scene| scene.id != from && !scene.locked && scene.scope != *scope)
            .map(|scene| {
                Edit::PutScene(Scene {
                    scope: scope.clone(),
                    stored: Some(scene.stored().into_owned()),
                    ..scene.clone()
                })
            })
            .collect())
    }
}

/// True for a level in dB that a relative update moves: a fader, a send
/// level or a DCA fader.
const fn is_level(target: &ParamRef) -> bool {
    matches!(
        target,
        ParamRef::Channel(_, ChannelParam::Fader)
            | ParamRef::Bus(_, BusParam::Fader)
            | ParamRef::DcaFader(_)
            | ParamRef::Send {
                param: SendParam::Level,
                ..
            }
    )
}

/// The change of one level in a relative update.
#[derive(Clone, Debug)]
struct Shift {
    /// The change in dB since the reference scene.
    db: f32,
    /// The range of the level.
    range: RangeInclusive<f32>,
}

/// For an old target table: the new table, where each new value comes
/// from, and the shift of each old value (relative).
type Plan<'a> = (StateRef, Vec<Slot>, Vec<Option<&'a Shift>>);

/// Where each value of a new body comes from.
#[derive(Clone, Copy, Debug)]
enum Slot {
    /// The old value at this index.
    Old(usize),
    /// The current value at this index of [`Capture::values`].
    New(usize),
}

/// A capture of the current values of `part` of the mix into scenes. It
/// holds what it needs from the show, so [`Capture::run`] needs none.
///
/// - Absolute: in each body, the values that `part` names replace the old
///   ones, and a body that did not hold them gets them at their place in
///   capture order. Names, groups and preamps in `part` too.
/// - Relative to a reference scene: each level of `part` (fader, send
///   level, DCA fader) moves in each body by its change since the
///   reference scene's value, in dB, within its range. A body that does
///   not hold a level does not get it, a level that the reference does not
///   hold or that is off (-inf dB) now or there changes nowhere, an off
///   level stays off, and nothing else changes.
///
/// The record of what a body holds ([`Stored`]) gains `part` in absolute
/// mode, and does not change in relative mode.
#[derive(Clone, Debug)]
pub struct Capture {
    part: RecallScope,
    /// The current values within `part`, in capture order (absolute).
    values: Vec<Setting>,
    /// The targets of `values`.
    named: HashSet<ParamRef>,
    /// The place of each target of the show in capture order.
    rank: HashMap<ParamRef, usize>,
    /// The strips whose names, and whose groups, `part` holds, with the
    /// current settings.
    names: (HashSet<StripRef>, Vec<NameSetting>),
    members: (HashSet<StripRef>, Vec<MemberSetting>),
    /// The place of each strip of the show.
    strip_rank: HashMap<StripRef, usize>,
    /// The current preamps, when `part` holds them.
    preamps: Option<Vec<PreampSetting>>,
    /// Relative: the change of each level.
    shifts: Option<HashMap<ParamRef, Shift>>,
    /// The owner of each FX instance that a rule of `part` names, and the
    /// instances whose values `values` holds.
    fx_owner: HashMap<FxId, StripRef>,
    captured_fx: HashSet<FxId>,
}

impl Capture {
    /// A capture of `part` of `show` as it is now; relative to the body
    /// `reference` of a scene when given.
    pub fn new(show: &Show, part: RecallScope, reference: Option<&SceneContent>) -> Self {
        let values = show.capture(&part);
        let shifts = reference.map(|reference| {
            let before: HashMap<ParamRef, ParamValue> = (reference.values.iter())
                .map(|setting| (setting.target, setting.value))
                .collect();
            (values.iter())
                .filter(|setting| is_level(&setting.target))
                .filter_map(|setting| {
                    let (ParamValue::Number(now), Some(ParamValue::Number(then))) =
                        (setting.value, before.get(&setting.target).copied())
                    else {
                        return None;
                    };
                    let db = now - then;
                    let Ok((_, ValueSpec::Number { range, .. })) = show.param(&setting.target)
                    else {
                        return None;
                    };
                    db.is_finite()
                        .then_some((setting.target, Shift { db, range }))
                })
                .collect()
        });
        let strips: Vec<StripRef> = show.strips().map(Strip::strip_ref).collect();
        let holding = |group| -> HashSet<StripRef> {
            (strips.iter().copied())
                .filter(|strip| part.contains(*strip, group))
                .collect()
        };
        let name_strips = holding(ParamGroup::Names);
        let member_strips = holding(ParamGroup::Membership);
        let fx_owner = (part.0.iter())
            .filter_map(|rule| match rule.strips {
                StripSet::Fx(fx) => Some((fx, show.fx_owner(fx)?)),
                _ => None,
            })
            .collect();
        Self {
            names: (name_strips, show.capture_names(&part)),
            members: (member_strips, show.capture_members(&part)),
            preamps: part.holds_preamps().then(|| show.capture_preamps(&part)),
            named: values.iter().map(|setting| setting.target).collect(),
            captured_fx: values
                .iter()
                .filter_map(|setting| setting.target.fx())
                .collect(),
            rank: (show.capture_order().enumerate())
                .map(|(rank, target)| (target, rank))
                .collect(),
            strip_rank: strips
                .iter()
                .enumerate()
                .map(|(at, strip)| (*strip, at))
                .collect(),
            values,
            shifts,
            fx_owner,
            part,
        }
    }

    /// The new head of each of `scenes` that changes, with its new body in
    /// `store`, in order. A body that stays the same gives no head. Scenes
    /// that shared a target table share the new one, which is made once.
    ///
    /// # Errors
    ///
    /// [`ModelError::SceneData`] for a body or table that `store` does not
    /// hold or that does not decode, and [`ModelError::SceneDataSize`].
    pub fn run<S: SceneStore + ?Sized>(
        &self,
        scenes: &[Scene],
        store: &mut S,
    ) -> Result<Vec<Scene>, ModelError> {
        // For each old table: the new table and where each value comes from.
        let mut plans: HashMap<StateRef, Plan<'_>> = HashMap::new();
        let mut heads = Vec::new();
        for scene in scenes {
            let invalid = || ModelError::SceneData(scene.id);
            let bytes = store.scene_data(&scene.body).ok_or_else(invalid)?;
            let body: Body = crate::cbor::decode(bytes).map_err(|_| invalid())?;
            let (table, slots, shifts) = match plans.entry(body.targets) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let bytes = store.scene_data(&body.targets).ok_or_else(invalid)?;
                    let targets: Vec<ParamRef> =
                        crate::cbor::decode(bytes).map_err(|_| invalid())?;
                    let (slots, shifts) = self.plan(&targets);
                    let table = if self.shifts.is_some() {
                        body.targets
                    } else {
                        let new: Vec<ParamRef> = (slots.iter())
                            .map(|slot| match *slot {
                                Slot::Old(at) => targets[at],
                                Slot::New(at) => self.values[at].target,
                            })
                            .collect();
                        put(store, crate::cbor::encode(&new))?
                    };
                    entry.insert((table, slots, shifts))
                }
            };
            if shifts.len() != body.values.len() {
                return Err(invalid());
            }
            let values = (slots.iter())
                .map(|slot| match *slot {
                    Slot::Old(at) => match (body.values[at], shifts[at]) {
                        (ParamValue::Number(old), Some(shift)) => ParamValue::Number(
                            (old + shift.db).clamp(*shift.range.start(), *shift.range.end()),
                        ),
                        (old, _) => old,
                    },
                    Slot::New(at) => self.values[at].value,
                })
                .collect();
            let (names, members, preamps) = if self.shifts.is_some() {
                (body.names, body.members, body.preamps)
            } else {
                let (strips, current) = &self.names;
                let names = merge(body.names, current, |s| s.strip, strips, &self.strip_rank);
                let (strips, current) = &self.members;
                let members = merge(body.members, current, |s| s.strip, strips, &self.strip_rank);
                (names, members, self.preamps.clone().unwrap_or(body.preamps))
            };
            let new = Body {
                targets: *table,
                values,
                preamps,
                names,
                members,
            };
            let reference = put(store, crate::cbor::encode(&new))?;
            if reference == scene.body {
                continue;
            }
            let count = |len: usize| u32::try_from(len).unwrap_or(u32::MAX);
            let counts = SceneCounts {
                values: count(new.values.len()),
                preamps: count(new.preamps.len()),
                names: count(new.names.len()),
                members: count(new.members.len()),
            };
            let stored = if self.shifts.is_some() {
                scene.stored.clone()
            } else {
                Some(self.stored(&scene.stored()))
            };
            heads.push(Scene {
                body: reference,
                counts,
                stored,
                ..scene.clone()
            });
        }
        Ok(heads)
    }

    /// For an old table `targets`: where each new value comes from, and
    /// for each old value its shift in dB (relative).
    fn plan(&self, targets: &[ParamRef]) -> (Vec<Slot>, Vec<Option<&Shift>>) {
        if let Some(shifts) = &self.shifts {
            let slots = (0..targets.len()).map(Slot::Old).collect();
            let shifts = targets.iter().map(|target| shifts.get(target)).collect();
            return (slots, shifts);
        }
        // The old values that stay, merged with the new ones by capture
        // order. An old target that the show no longer has keeps its place.
        let mut slots = Vec::with_capacity(targets.len() + self.values.len());
        let mut next = 0;
        for (at, target) in targets.iter().enumerate() {
            if self.named.contains(target) {
                continue;
            }
            if let Some(rank) = self.rank.get(target) {
                while next < self.values.len() && self.rank[&self.values[next].target] < *rank {
                    slots.push(Slot::New(next));
                    next += 1;
                }
            }
            slots.push(Slot::Old(at));
        }
        slots.extend((next..self.values.len()).map(Slot::New));
        (slots, vec![None; targets.len()])
    }

    /// What a body holds after this capture, from what it held.
    fn stored(&self, old: &Stored) -> Stored {
        let part_fx: HashSet<FxId> = (self.part.0.iter())
            .filter_map(|rule| match rule.strips {
                StripSet::Fx(fx) => Some(fx),
                _ => None,
            })
            .collect();
        let mut rules: Vec<ScopeRule> = (old.scope.0.iter())
            .filter(|rule| match rule.strips {
                StripSet::Fx(fx) => !part_fx.contains(&fx) && !self.captured_fx.contains(&fx),
                _ => true,
            })
            .cloned()
            .collect();
        for rule in &self.part.0 {
            match &rule.strips {
                StripSet::Fx(fx) => {
                    let held = rule.groups.contains(ParamGroup::Inserts)
                        || old.holds_fx(*fx, self.fx_owner.get(fx).copied());
                    rules.push(ScopeRule {
                        strips: StripSet::Fx(*fx),
                        groups: if held {
                            GroupSet::INSERTS
                        } else {
                            GroupSet::EMPTY
                        },
                    });
                }
                StripSet::All if !old.added.is_empty() => {
                    rules.push(rule.clone());
                    rules.push(ScopeRule {
                        strips: StripSet::Only(old.added.clone()),
                        groups: rule.groups,
                    });
                }
                _ => rules.push(rule.clone()),
            }
        }
        Stored {
            scope: tidy(rules),
            added: old.added.clone(),
        }
    }
}

/// `old` without the entries of `replaced` strips, merged with `current`
/// by strip order. An entry of a strip that the show no longer has keeps
/// its place.
fn merge<T: Clone>(
    old: Vec<T>,
    current: &[T],
    strip: impl Fn(&T) -> StripRef,
    replaced: &HashSet<StripRef>,
    rank: &HashMap<StripRef, usize>,
) -> Vec<T> {
    let mut out = Vec::with_capacity(old.len() + current.len());
    let mut next = current.iter().peekable();
    for entry in old
        .into_iter()
        .filter(|entry| !replaced.contains(&strip(entry)))
    {
        if let Some(at) = rank.get(&strip(&entry)) {
            while let Some(new) = next.next_if(|new| rank.get(&strip(new)) < Some(at)) {
                out.push(new.clone());
            }
        }
        out.push(entry);
    }
    out.extend(next.cloned());
    out
}

/// `rules` in a short form that holds the same: one rule for every strip,
/// one rule per set of groups for listed strips, then the FX rules.
fn tidy(rules: Vec<ScopeRule>) -> RecallScope {
    let mut all = GroupSet::EMPTY;
    let mut lists: Vec<(GroupSet, Vec<StripRef>)> = Vec::new();
    let mut fx = Vec::new();
    for rule in rules {
        match rule.strips {
            StripSet::All => all = rule.groups.union(all),
            StripSet::Only(strips) if rule.groups != GroupSet::EMPTY => {
                let at = (lists.iter())
                    .position(|(groups, _)| *groups == rule.groups)
                    .unwrap_or_else(|| {
                        lists.push((rule.groups, Vec::new()));
                        lists.len() - 1
                    });
                let list = &mut lists[at].1;
                for strip in strips {
                    if !list.contains(&strip) {
                        list.push(strip);
                    }
                }
            }
            StripSet::Only(_) => {}
            StripSet::Fx(_) => fx.push(rule),
        }
    }
    let mut out = Vec::new();
    if all != GroupSet::EMPTY {
        out.push(ScopeRule {
            strips: StripSet::All,
            groups: all,
        });
    }
    out.extend(lists.into_iter().map(|(groups, strips)| ScopeRule {
        strips: StripSet::Only(strips),
        groups,
    }));
    out.extend(fx);
    RecallScope(out)
}
