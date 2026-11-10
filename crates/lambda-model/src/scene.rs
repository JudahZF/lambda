//! Scenes, recall scope and recall safes.
//!
//! A scene stores parameter values, send settings, source A/B selection and
//! insert bypass. It never stores structure, patch or FX allocation, so a
//! recall cannot fail admission. The model captures scenes and plans
//! recalls; the engine runs the ramps.
//!
//! Recall timing: continuous values ramp over the scene's ramp time. A mute
//! that turns on changes at the start of the recall. Every other discrete
//! value changes at the end.
//!
//! The show's scene pointers name the last recalled scene and the next
//! scene, in number order. A locked scene keeps its scope and values.

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::id::{SceneId, StripRef};
use crate::param::{BusParam, ChannelParam, ParamGroup, ParamRef, ParamSet, ParamValue, Ramp};
use crate::show::Show;

/// A set of parameter groups. CDDL `group-set`: a bit mask where bit `n`
/// is the group with code `n`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GroupSet(u8);

impl GroupSet {
    /// No group.
    pub const EMPTY: Self = Self(0);
    /// Every group.
    pub const ALL: Self = Self(0b11_1111);

    /// The set with `group` added.
    #[must_use]
    pub const fn with(self, group: ParamGroup) -> Self {
        Self(self.0 | Self::bit(group))
    }

    /// True if the set holds `group`.
    pub const fn contains(self, group: ParamGroup) -> bool {
        self.0 & Self::bit(group) != 0
    }

    const fn bit(group: ParamGroup) -> u8 {
        1 << group as u8
    }
}

impl FromIterator<ParamGroup> for GroupSet {
    fn from_iter<I: IntoIterator<Item = ParamGroup>>(groups: I) -> Self {
        groups.into_iter().fold(Self::EMPTY, Self::with)
    }
}

impl<C> Encode<C> for GroupSet {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u8(self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for GroupSet {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        let bits = d.u8()?;
        if bits & !Self::ALL.0 == 0 {
            Ok(Self(bits))
        } else {
            Err(decode::Error::message("unknown parameter group bit").at(position))
        }
    }
}

/// The strips of a scope rule. CDDL `strip-set`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum StripSet {
    /// Every strip, also strips added later.
    #[n(0)]
    All,
    /// The listed strips.
    #[n(1)]
    Only(#[n(0)] Vec<StripRef>),
}

impl StripSet {
    /// True if the set holds `strip`.
    pub fn contains(&self, strip: StripRef) -> bool {
        match self {
            Self::All => true,
            Self::Only(strips) => strips.contains(&strip),
        }
    }
}

/// Some parameter groups of some strips. CDDL `scope-rule`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ScopeRule {
    /// The strips.
    #[n(0)]
    pub strips: StripSet,
    /// The parameter groups.
    #[n(1)]
    pub groups: GroupSet,
}

/// A recall scope: the union of its rules. A scene's scope says what the
/// scene recalls. The show's recall safes use the same form and say what
/// no recall changes. CDDL `recall-scope`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(transparent)]
pub struct RecallScope(#[n(0)] pub Vec<ScopeRule>);

impl RecallScope {
    /// Every group of every strip.
    pub fn everything() -> Self {
        Self(vec![ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::ALL,
        }])
    }

    /// True if a rule holds `group` of `strip`.
    pub fn contains(&self, strip: StripRef, group: ParamGroup) -> bool {
        self.0
            .iter()
            .any(|rule| rule.groups.contains(group) && rule.strips.contains(strip))
    }

    /// True if a rule for every strip holds [`ParamGroup::Groups`]: the
    /// parameters of the DCA and mute groups belong to no strip.
    pub fn holds_groups(&self) -> bool {
        self.0
            .iter()
            .any(|rule| rule.strips == StripSet::All && rule.groups.contains(ParamGroup::Groups))
    }
}

/// One stored value. CDDL `setting`: `[target, value]`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub struct Setting {
    /// The parameter. Always one with a [`ParamGroup`].
    #[n(0)]
    pub target: ParamRef,
    /// The value.
    #[n(1)]
    pub value: ParamValue,
}

/// A scene. CDDL `scene`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Scene {
    /// Key 0: the ID.
    #[n(0)]
    pub id: SceneId,
    /// Key 1: the scene number, unique in the show. MIDI program changes
    /// and show control use it.
    #[n(1)]
    pub number: u16,
    /// Key 2: the operator name.
    #[n(2)]
    pub name: String,
    /// Key 3: the time that continuous values take to reach their values.
    #[n(3)]
    pub ramp: Ramp,
    /// Key 4: what the scene recalls.
    #[n(4)]
    pub scope: RecallScope,
    /// Key 5: the stored values, in the order of [`Show::capture`]. Each
    /// parameter occurs at most once.
    #[n(5)]
    pub values: Vec<Setting>,
    /// Key 6: the operator's notes, free text. Left out of the document
    /// while empty.
    #[cbor(n(6), default, skip_if = "String::is_empty")]
    pub notes: String,
    /// Key 7: true if the scene is locked. A locked scene keeps its scope
    /// and its stored values, and cannot be removed. Its name, number,
    /// ramp, notes and the lock itself can change, and it recalls as
    /// usual. Left out of the document while false.
    #[cbor(n(7), default, skip_if = "std::ops::Not::not")]
    pub locked: bool,
}

/// The scene pointers of a show. CDDL `scene-pointers`.
///
/// Scenes are in the order of their numbers. Go recalls `next`, sets
/// `last` to it and moves `next` to the scene after it. The engine sets
/// the pointers; a client changes them with scene requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ScenePointers {
    /// Key 0: the scene that was recalled last.
    #[n(0)]
    pub last: Option<SceneId>,
    /// Key 1: the scene that Go recalls.
    #[n(1)]
    pub next: Option<SceneId>,
    /// Key 2: true while the engine can take back the last recall
    /// (`SceneRequest::Undo`). The engine keeps the undo record in memory
    /// only, so it clears this flag in a show that it loads or starts with.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub undo: bool,
}

impl ScenePointers {
    /// True for the default: no pointers and no undo. A show writes no
    /// pointers section then.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The parameter sets of one recall. The engine applies `start` at once
/// (continuous values ramp over `ramp`) and `end` when the ramp is done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecallPlan {
    /// Sets to apply at the start of the recall: continuous values (they
    /// ramp) and mutes that turn on.
    pub start: Vec<ParamSet>,
    /// Sets to apply at the end of the ramp: every discrete value except a
    /// mute that turns on, so the new routing starts after the levels
    /// settle.
    pub end: Vec<ParamSet>,
    /// The ramp time.
    pub ramp: Ramp,
}

impl Show {
    /// Captures the current values within `scope`. The order is fixed:
    /// channels, then buses, each as [`Show::strip_params`] lists them, then
    /// the groups as [`Show::group_params`] lists them. Solo and the cue bus
    /// are never captured.
    pub fn capture(&self, scope: &RecallScope) -> Vec<Setting> {
        self.strips()
            .flat_map(|strip| self.strip_params(strip.strip_ref()))
            .chain(self.group_params())
            .filter(|target| self.in_scope(target, scope))
            .filter_map(|target| {
                let (value, _) = self.param(&target).ok()?;
                Some(Setting { target, value })
            })
            .collect()
    }

    /// Plans the recall of `scene`: the sets that bring each stored value
    /// inside the scene's scope and outside the show's recall safes back,
    /// in stored order. It skips values that are already current, and
    /// values whose object no longer exists or whose range has changed.
    ///
    /// Continuous values ramp over the scene's ramp time and start at once.
    /// A mute that turns on changes at the start. Every other discrete value
    /// (a mute that turns off, send on/off, send tap, source A/B, polarity,
    /// insert bypass) changes at the end.
    pub fn plan_recall(&self, scene: &Scene) -> RecallPlan {
        let mut plan = RecallPlan {
            ramp: scene.ramp,
            ..RecallPlan::default()
        };
        for setting in &scene.values {
            let target = setting.target;
            let in_scope = self.in_scope(&target, &scene.scope);
            let safe = self.in_scope(&target, &self.safes);
            if !in_scope || safe {
                continue;
            }
            let Ok((current, spec)) = self.param(&target) else {
                continue;
            };
            if current == setting.value || spec.check(target, setting.value).is_err() {
                continue;
            }
            let ramp = (spec.can_ramp() && scene.ramp != Ramp::ZERO).then_some(scene.ramp);
            let set = ParamSet {
                target,
                value: setting.value,
                ramp,
            };
            if spec.can_ramp() || is_mute_on(&target, setting.value) {
                plan.start.push(set);
            } else {
                plan.end.push(set);
            }
        }
        plan
    }

    /// True if `scope` holds `target`: the group of `target` on the strip
    /// that holds it, or, for a group parameter, [`RecallScope::holds_groups`].
    pub fn in_scope(&self, target: &ParamRef, scope: &RecallScope) -> bool {
        match (self.owner(target), target.group()) {
            (_, Some(ParamGroup::Groups)) => scope.holds_groups(),
            (Some(strip), Some(group)) => scope.contains(strip, group),
            _ => false,
        }
    }
}

/// True if the set of `value` on `target` turns a mute on: a strip mute, a
/// DCA mute or a mute group.
fn is_mute_on(target: &ParamRef, value: ParamValue) -> bool {
    value == ParamValue::Switch(true)
        && matches!(
            target,
            ParamRef::Channel(_, ChannelParam::Mute)
                | ParamRef::Bus(_, BusParam::Mute)
                | ParamRef::DcaMute(_)
                | ParamRef::MuteGroup(_)
        )
}

impl Scene {
    /// A scene that stores the current values of `show` within `scope`.
    pub fn capture(
        show: &Show,
        id: SceneId,
        number: u16,
        name: impl Into<String>,
        ramp: Ramp,
        scope: RecallScope,
    ) -> Self {
        Self {
            id,
            number,
            name: name.into(),
            ramp,
            values: show.capture(&scope),
            scope,
            notes: String::new(),
            locked: false,
        }
    }
}

impl Show {
    /// Checks that `scene`, in place of the scene with its ID, keeps a
    /// locked scene's scope and stored values.
    pub(crate) fn check_put_scene(&self, scene: &Scene) -> Result<(), ModelError> {
        match self.scene(scene.id) {
            Ok(old) if old.locked && (old.scope != scene.scope || old.values != scene.values) => {
                Err(ModelError::SceneLocked(scene.id))
            }
            _ => Ok(()),
        }
    }

    /// The scene after `scene` in number order, or the first scene for
    /// `None` or a scene that does not exist. `None` after the last scene.
    pub fn scene_after(&self, scene: Option<SceneId>) -> Option<SceneId> {
        let number = scene.and_then(|id| self.scene(id).ok()).map(|s| s.number);
        self.scenes
            .iter()
            .filter(|s| number.is_none_or(|number| s.number > number))
            .min_by_key(|s| s.number)
            .map(|s| s.id)
    }

    /// The scene before `scene` in number order, or the last scene for
    /// `None` or a scene that does not exist. `None` before the first
    /// scene.
    pub fn scene_before(&self, scene: Option<SceneId>) -> Option<SceneId> {
        let number = scene.and_then(|id| self.scene(id).ok()).map(|s| s.number);
        self.scenes
            .iter()
            .filter(|s| number.is_none_or(|number| s.number < number))
            .max_by_key(|s| s.number)
            .map(|s| s.id)
    }
}
