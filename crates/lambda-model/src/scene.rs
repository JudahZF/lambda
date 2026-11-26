//! Scenes, recall scope and recall safes.
//!
//! A scene is a head ([`Scene`]: number, name, ramp, scope, notes, lock
//! and counts) and a body ([`SceneContent`]) by reference. Snapshots and
//! deltas hold heads only; the engine keeps the bodies by hash, as it
//! keeps plug-in states, and a show document holds them in its scene data
//! ([`SceneData`]). A body names its parameters through a target table
//! that scenes of the same scope and structure share.
//!
//! A scene stores parameter values, send settings, source A/B selection and
//! insert bypass. It never stores patch, FX allocation or other structure
//! that needs a new plan. Only a send tap change that moves the alignment
//! needs one; the engine admits it at the start of the recall, also when
//! it changes at the end. The model captures scenes and plans recalls; the
//! engine runs the ramps.
//!
//! Recall timing: continuous values ramp over the scene's ramp time from
//! the start. A switch that closes a path (a mute or a mute group that
//! turns on, a send that turns off) changes at the start, and one that
//! opens a path changes at the end, so no path sounds during the ramp that
//! neither scene has open. The one exception is a fade: when a ramped
//! recall moves the acting level of the path (in dB) toward the switch's
//! side, up for a path that opens and down for one that closes, the switch
//! changes at the other end, so the ramp is heard: a fade-in opens at the
//! start, a fade-out closes at the end. The acting level of a strip mute is
//! the strip's fader plus the faders of the DCAs that hold the strip, of a
//! DCA mute its fader, and of a send its level plus the fader of its bus; a
//! mute group has no level. The rule compares the level before the recall
//! with the level after it, with the membership after it
//! ([`Show::plan_recall`]), so a strip whose fader goes up while its DCA
//! goes down further fades down. Every other discrete value (send tap,
//! source A/B, polarity, insert bypass) changes at the end.
//!
//! The show's scene pointers name the last recalled scene and the next
//! scene, in number order. A locked scene keeps its scope and values.
//!
//! A scene also stores the gain and pad of each preamp (`SceneContent::preamps`)
//! when its scope holds [`ParamGroup::Preamps`]; a recall changes them by
//! `SetPreamp` edits ([`Show::plan_preamp_recall`]). A new show's recall
//! safes hold that group, so no recall moves a preamp until the operator
//! changes the safes. Phantom power and the high-pass filter are never in
//! a scene.
//!
//! A scene can also store, for each strip, its name and colour
//! (`SceneContent::names`, [`ParamGroup::Names`]) and its DCA and mute group
//! membership (`SceneContent::members`, [`ParamGroup::Membership`]). Both groups
//! are off in every scene from before them and in a new scene. A recall
//! changes them by `RenameStrip`, `SetColour` and `SetMember` edits
//! ([`Show::plan_name_recall`], [`Show::plan_member_recall`]), which need
//! no new plan. A recall safe strip keeps its name and its membership.
//!
//! Membership timing: the edits commit at the start of the recall, in one
//! change with the values that change at the start. The
//! acting fader of each strip whose groups change does not jump: it moves
//! from its value just before the recall to its new acting value (its own
//! fader and its new DCA faders, as they ramp) over the ramp time. A cut
//! changes all at once. The engine runs this; the show holds the new
//! membership from the start.
//!
//! Mute holds: the membership edits apply at the start, but a group or DCA
//! mute that turns off waits for the end. So the show during a ramp can
//! mute a strip that is open before and after (it joins a group that turns
//! off), or open one that is muted before and after. The invariant: for
//! every strip, if its acting mute ([`Show::mutes`]) is the same before
//! and after the recall, it keeps that mute at every moment of the ramp,
//! whatever the order of its membership edits and its own, group and DCA
//! switches. [`Show::mute_holds`] gives the strips that the engine holds
//! for the ramp to keep it. A strip that opens stays muted to the end when
//! only its new membership opens it, as a switch that opens a path, and
//! opens at the start when a fade opens it; a strip that closes follows
//! the timing rule.
//!
//! A scope rule names strips or one FX instance. An FX rule decides for its
//! instance, before the strip rules: with [`ParamGroup::Inserts`] the scope
//! holds the instance's values (bypass, parameters and plug-in values);
//! with no group it holds none of them.

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::capture::{Capture, SceneSet};
use crate::edit::Edit;
use crate::error::ModelError;
use crate::fx::StateRef;
use crate::groups::{Dca, combined_fader_db};
use crate::id::{
    BusId, CueListId, DcaId, FxId, GroupRef, ListCueId, MuteGroupId, ObjectRef, SceneId, StripRef,
};
use crate::param::{
    BusParam, ChannelParam, ParamGroup, ParamRef, ParamSet, ParamValue, Ramp, SendParam,
};
use crate::preamp::PreampSetting;
use crate::scene_actions::SceneSend;
use crate::show::Show;
use crate::softkey::SoftKeyAction;
use crate::strip::{Colour, Strip};

/// A set of parameter groups. CDDL `group-set`: a bit mask where bit `n`
/// is the group with code `n`. Names (bit 7) and Membership (bit 8) came
/// later; a mask from before them has neither and decodes unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GroupSet(u16);

impl GroupSet {
    /// No group.
    pub const EMPTY: Self = Self(0);
    /// Every group.
    pub const ALL: Self = Self(0b1_1111_1111);
    /// Every group but [`ParamGroup::Names`] and
    /// [`ParamGroup::Membership`]: the groups of a new scene.
    pub const VALUES: Self = Self(0b111_1111);
    /// Only [`ParamGroup::Inserts`]: the groups of an FX rule that holds its
    /// instance.
    pub const INSERTS: Self = Self::EMPTY.with(ParamGroup::Inserts);

    /// The set with `group` added.
    #[must_use]
    pub const fn with(self, group: ParamGroup) -> Self {
        Self(self.0 | Self::bit(group))
    }

    /// The groups of both sets.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// True if the set holds `group`.
    pub const fn contains(self, group: ParamGroup) -> bool {
        self.0 & Self::bit(group) != 0
    }

    const fn bit(group: ParamGroup) -> u16 {
        1 << group as u16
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
        e.u16(self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for GroupSet {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        let bits = d.u16()?;
        if bits & !Self::ALL.0 == 0 {
            Ok(Self(bits))
        } else {
            Err(decode::Error::message("unknown parameter group bit").at(position))
        }
    }
}

/// What a scope rule selects: strips, or one FX instance. CDDL
/// `strip-set`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum StripSet {
    /// Every strip, also strips added later.
    #[n(0)]
    All,
    /// The listed strips.
    #[n(1)]
    Only(#[n(0)] Vec<StripRef>),
    /// One FX instance, wherever it is. Its rule holds no group or only
    /// [`ParamGroup::Inserts`], and it decides for the instance before the
    /// strip rules. A scope names an instance in at most one rule. Removing
    /// the instance removes the rule.
    #[n(2)]
    Fx(#[n(0)] FxId),
}

impl StripSet {
    /// True if the set holds `strip`. An FX rule holds no strip.
    pub fn contains(&self, strip: StripRef) -> bool {
        match self {
            Self::All => true,
            Self::Only(strips) => strips.contains(&strip),
            Self::Fx(_) => false,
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
    /// Every value group of every strip ([`GroupSet::VALUES`]): all but
    /// names and membership. The scope of a new scene.
    pub fn everything() -> Self {
        Self(vec![ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::VALUES,
        }])
    }

    /// Every group of every strip, names and membership too
    /// ([`GroupSet::ALL`]): the scope of an undo of a recall.
    pub fn whole() -> Self {
        Self(vec![ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::ALL,
        }])
    }

    /// The rule that names the FX instance `fx`, if any.
    pub fn fx_rule(&self, fx: FxId) -> Option<&ScopeRule> {
        self.0.iter().find(|rule| rule.strips == StripSet::Fx(fx))
    }

    /// True if a strip rule holds `group` of `strip`. FX rules are not
    /// asked: [`Show::in_scope`] applies them first.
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

/// The most scenes of one show.
pub const MAX_SCENES: usize = 1000;

/// The most bytes of one scene body or one target table: 16 MiB, as a
/// plug-in state.
pub const MAX_SCENE_DATA_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes of the scene data of one show, every body and target
/// table counted once: 128 MiB. A full scene of a show of 128 channels
/// and 48 buses has a body of about 130 KiB, so about 900 such scenes fit.
pub const MAX_SHOW_SCENE_BYTES: u64 = 128 * 1024 * 1024;

/// A scene: its head. The stored values are in its body, by reference
/// (architecture section 6, "Scenes by reference"). CDDL `scene`.
///
/// Every snapshot and delta holds heads only. A client reads a body only
/// when it needs one; a list needs only the head and its counts.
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
    /// Key 6: the operator's notes, free text. Left out of the document
    /// while empty.
    #[cbor(n(6), default, skip_if = "String::is_empty")]
    pub notes: String,
    /// Key 7: true if the scene is locked. A locked scene keeps its scope
    /// and its body, and cannot be removed. Its name, number, ramp, notes
    /// and the lock itself can change, and it recalls as usual. Left out
    /// of the document while false.
    #[cbor(n(7), default, skip_if = "std::ops::Not::not")]
    pub locked: bool,
    /// Key 11: the body ([`SceneContent`]) by reference. Keys 5 and 8 to
    /// 10 held the content inline in format 1 ([`crate::load_show`]).
    #[cbor(n(11), default)]
    pub body: StateRef,
    /// Key 12: what the body holds, for lists.
    #[cbor(n(12), default)]
    pub counts: SceneCounts,
    /// Key 13: which groups of which strips the body holds values for
    /// ([`Stored`]). Absent in a scene from before it: the scope stands in
    /// ([`Scene::stored`]).
    #[cbor(n(13), default, skip_if = "Option::is_none")]
    pub stored: Option<Stored>,
    /// Key 14: the states that a recall of this scene sets besides its
    /// values, in order, in the recall's change ([`Show::scene_action_sets`]). At
    /// most [`MAX_SCENE_ACTIONS`]. Absent while empty.
    #[cbor(n(14), default, skip_if = "Vec::is_empty")]
    pub actions: Vec<SoftKeyAction>,
    /// Key 15: the MIDI and OSC messages that the host of the engine in
    /// control sends after the commit of a recall of this scene, in order
    /// ([`SceneSend`]). With `actions`, at most [`MAX_SCENE_ACTIONS`].
    /// Absent while empty.
    #[cbor(n(15), default, skip_if = "Vec::is_empty")]
    pub sends: Vec<SceneSend>,
}

/// The most actions of one scene.
pub const MAX_SCENE_ACTIONS: usize = 8;

/// Which groups of which strips a scene's body holds values for: the
/// scopes of the captures that made it (Store, Update, Capture). The
/// scope editor shows from it, with no body, whether a group in scope has
/// values to recall. CDDL `scene-stored`.
///
/// A rule for every strip covers the strips of the show at the capture:
/// a strip added later is in `added` and holds none of those groups until
/// a capture names it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Stored {
    /// Key 0: the union of the captured scopes. An FX rule with no group
    /// says that the body holds none of that instance's values.
    #[n(0)]
    pub scope: RecallScope,
    /// Key 1: the strips added to the show after a capture of every
    /// strip. Absent while empty.
    #[cbor(n(1), default, skip_if = "Vec::is_empty")]
    pub added: Vec<StripRef>,
}

impl Stored {
    /// What a capture of `scope` stores.
    pub fn of(scope: &RecallScope) -> Self {
        Self {
            scope: scope.clone(),
            added: Vec::new(),
        }
    }

    /// True if the body holds `group` of `strip`. For an FX instance, see
    /// [`Stored::holds_fx`].
    pub fn holds(&self, strip: StripRef, group: ParamGroup) -> bool {
        (self.scope.0.iter()).any(|rule| {
            rule.groups.contains(group)
                && match &rule.strips {
                    StripSet::All => !self.added.contains(&strip),
                    StripSet::Only(strips) => strips.contains(&strip),
                    StripSet::Fx(_) => false,
                }
        })
    }

    /// True if the body holds `group` of no strip: [`ParamGroup::Groups`]
    /// or [`ParamGroup::Preamps`], which only a rule for every strip holds.
    pub fn holds_shared(&self, group: ParamGroup) -> bool {
        (self.scope.0.iter())
            .any(|rule| rule.strips == StripSet::All && rule.groups.contains(group))
    }

    /// Whether the body holds the values of the FX instance `fx` on
    /// `owner`: its FX rule decides, else the Inserts of its strip.
    pub fn holds_fx(&self, fx: FxId, owner: Option<StripRef>) -> bool {
        match self.scope.fx_rule(fx) {
            Some(rule) => rule.groups.contains(ParamGroup::Inserts),
            None => owner.is_some_and(|strip| self.holds(strip, ParamGroup::Inserts)),
        }
    }
}

impl Scene {
    /// What the body holds. A scene from before [`Stored`] holds what its
    /// scope holds.
    pub fn stored(&self) -> std::borrow::Cow<'_, Stored> {
        match &self.stored {
            Some(stored) => std::borrow::Cow::Borrowed(stored),
            None => std::borrow::Cow::Owned(Stored::of(&self.scope)),
        }
    }
}

/// How many entries a scene body holds. CDDL `scene-counts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct SceneCounts {
    /// The stored values.
    #[n(0)]
    pub values: u32,
    /// The preamps.
    #[n(1)]
    pub preamps: u32,
    /// The strips whose name and colour it holds.
    #[n(2)]
    pub names: u32,
    /// The strips whose groups it holds.
    #[n(3)]
    pub members: u32,
}

/// What a scene stores: the content of its body.
///
/// A body may name objects that the show no longer has: an edit that
/// removes an object does not rewrite bodies. A recall skips such a value,
/// as it skips a value whose range changed. Store and Update capture a new
/// body.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneContent {
    /// The stored values, in the order of [`Show::capture`]. Each
    /// parameter occurs at most once.
    pub values: Vec<Setting>,
    /// The gain and pad of each preamp, when the scope holds
    /// [`ParamGroup::Preamps`] at capture ([`Show::capture_preamps`]).
    pub preamps: Vec<PreampSetting>,
    /// The name and colour of each strip whose [`ParamGroup::Names`] the
    /// scope held at capture ([`Show::capture_names`]), in strip order,
    /// each strip at most once.
    pub names: Vec<NameSetting>,
    /// The DCA and mute groups of each strip whose
    /// [`ParamGroup::Membership`] the scope held at capture
    /// ([`Show::capture_members`]), in strip order, each strip at most
    /// once.
    pub members: Vec<MemberSetting>,
}

impl SceneContent {
    /// The counts of this content.
    pub fn counts(&self) -> SceneCounts {
        let count = |len: usize| u32::try_from(len).unwrap_or(u32::MAX);
        SceneCounts {
            values: count(self.values.len()),
            preamps: count(self.preamps.len()),
            names: count(self.names.len()),
            members: count(self.members.len()),
        }
    }

    /// Writes the content to `store`: its target table, then its body.
    /// Returns the body's reference and the counts. Scenes that store the
    /// same parameters share one table.
    ///
    /// # Errors
    ///
    /// [`ModelError::SceneDataSize`] if the body or the table passes
    /// [`MAX_SCENE_DATA_BYTES`].
    pub fn write<S: SceneStore + ?Sized>(
        &self,
        store: &mut S,
    ) -> Result<(StateRef, SceneCounts), ModelError> {
        let targets: Vec<ParamRef> = self.values.iter().map(|setting| setting.target).collect();
        let body = Body {
            targets: put(store, crate::cbor::encode(&targets))?,
            values: self.values.iter().map(|setting| setting.value).collect(),
            preamps: self.preamps.clone(),
            names: self.names.clone(),
            members: self.members.clone(),
        };
        Ok((put(store, crate::cbor::encode(&body))?, self.counts()))
    }
}

/// Puts `bytes` in `store` within [`MAX_SCENE_DATA_BYTES`].
pub(crate) fn put<S: SceneStore + ?Sized>(
    store: &mut S,
    bytes: Vec<u8>,
) -> Result<StateRef, ModelError> {
    if bytes.len() > MAX_SCENE_DATA_BYTES {
        return Err(ModelError::SceneDataSize(bytes.len() as u64));
    }
    Ok(store.put_scene_data(bytes))
}

/// A scene body in its encoded form. CDDL `scene-body`.
#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Body {
    /// Key 0: the target table, a `[* param-ref]`, by reference.
    #[n(0)]
    pub(crate) targets: StateRef,
    /// Key 1: one value for each target, in table order.
    #[n(1)]
    pub(crate) values: Vec<ParamValue>,
    #[cbor(n(2), default, skip_if = "Vec::is_empty")]
    pub(crate) preamps: Vec<PreampSetting>,
    #[cbor(n(3), default, skip_if = "Vec::is_empty")]
    pub(crate) names: Vec<NameSetting>,
    #[cbor(n(4), default, skip_if = "Vec::is_empty")]
    pub(crate) members: Vec<MemberSetting>,
}

/// The target table that the encoded body `bytes` names, read from its
/// first key only. `None` if `bytes` is not a body.
pub fn body_targets(bytes: &[u8]) -> Option<StateRef> {
    let mut d = Decoder::new(bytes);
    d.map().ok()?;
    (d.u8().ok()? == 0).then_some(())?;
    d.decode().ok()
}

/// The scene data that `bodies` name in `store`: each body and the target
/// table of each body that `store` holds, each once, in first-use order.
/// Scenes that share a table count it once. This is the one scene-data
/// budget: of a show document, of the engine in control and of the engine
/// that follows.
///
/// # Errors
///
/// [`ModelError::SceneDataSize`] if they pass [`MAX_SHOW_SCENE_BYTES`].
pub fn scene_data_names<S: SceneStore + ?Sized>(
    store: &S,
    bodies: impl IntoIterator<Item = StateRef>,
) -> Result<Vec<StateRef>, ModelError> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for body in bodies {
        let table = store.scene_data(&body).and_then(body_targets);
        for reference in std::iter::once(body).chain(table) {
            if seen.insert(reference) {
                names.push(reference);
            }
        }
    }
    let total: u64 = names.iter().map(|name| u64::from(name.size)).sum();
    if total > MAX_SHOW_SCENE_BYTES {
        return Err(ModelError::SceneDataSize(total));
    }
    Ok(names)
}

/// Where scene bodies and target tables are, by reference: the engine's
/// store, or the scene data of a show document ([`SceneData`]).
pub trait SceneStore {
    /// The bytes that `reference` names, hash and size.
    fn scene_data(&self, reference: &StateRef) -> Option<&[u8]>;
    /// Keeps `bytes` and returns their reference.
    fn put_scene_data(&mut self, bytes: Vec<u8>) -> StateRef;
}

/// The bodies and target tables of a show's scenes, in the document form
/// of a show (show key 27). The running show of an engine holds none: the
/// engine keeps them in its store. CDDL `scene-data`: each item's bytes,
/// in reference order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneData(BTreeMap<StateRef, Arc<[u8]>>);

impl SceneData {
    /// True if it holds nothing: the wire form.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each reference and its bytes.
    pub fn iter(&self) -> impl Iterator<Item = (&StateRef, &Arc<[u8]>)> {
        self.0.iter()
    }

    /// Adds `bytes` that are already shared, and returns their reference.
    pub fn insert(&mut self, bytes: Arc<[u8]>) -> StateRef {
        let reference = StateRef::of(&bytes);
        self.0.insert(reference, bytes);
        reference
    }

    /// Adds `bytes` under `reference` with no hash: the caller has checked
    /// that `reference` names them (the engine's store holds bytes by
    /// their checked reference).
    pub fn put(&mut self, reference: StateRef, bytes: Arc<[u8]>) {
        self.0.insert(reference, bytes);
    }

    /// Takes every item out: the show is in the wire form after it.
    pub fn take(&mut self) -> BTreeMap<StateRef, Arc<[u8]>> {
        std::mem::take(&mut self.0)
    }

    /// Keeps only the items in `named`.
    fn retain(&mut self, named: &HashSet<StateRef>) {
        self.0.retain(|reference, _| named.contains(reference));
    }
}

impl SceneStore for SceneData {
    fn scene_data(&self, reference: &StateRef) -> Option<&[u8]> {
        self.0.get(reference).map(AsRef::as_ref)
    }

    fn put_scene_data(&mut self, bytes: Vec<u8>) -> StateRef {
        self.insert(bytes.into())
    }
}

impl<C> Encode<C> for SceneData {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.array(self.0.len() as u64)?;
        for bytes in self.0.values() {
            e.bytes(bytes)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for SceneData {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        let len = (d.array()?).ok_or_else(|| {
            decode::Error::message("scene data has a definite length").at(position)
        })?;
        let mut data = Self::default();
        for _ in 0..len {
            data.insert(Arc::from(d.bytes()?));
        }
        Ok(data)
    }
}

/// Reads scene bodies from a store. It decodes each target table once,
/// so many scenes that share one table read fast.
pub struct SceneReader<'a, S: ?Sized> {
    store: &'a S,
    tables: HashMap<StateRef, Arc<[ParamRef]>>,
    /// The tables that passed the target rules of [`SceneReader::checked`].
    checked: HashSet<StateRef>,
}

impl<'a, S: SceneStore + ?Sized> SceneReader<'a, S> {
    /// A reader of `store`.
    pub fn new(store: &'a S) -> Self {
        Self {
            store,
            tables: HashMap::new(),
            checked: HashSet::new(),
        }
    }

    /// The content of `scene`'s body.
    ///
    /// # Errors
    ///
    /// [`ModelError::SceneData`] if the store does not hold the body or
    /// its table, one does not decode, or the counts differ from the
    /// scene's.
    pub fn content(&mut self, scene: &Scene) -> Result<SceneContent, ModelError> {
        self.read(scene).map(|(content, _)| content)
    }

    /// The content of `scene`'s body and the reference of its table.
    fn read(&mut self, scene: &Scene) -> Result<(SceneContent, StateRef), ModelError> {
        let invalid = || ModelError::SceneData(scene.id);
        let bytes = self.store.scene_data(&scene.body).ok_or_else(invalid)?;
        let body: Body = crate::cbor::decode(bytes).map_err(|_| invalid())?;
        let targets = if let Some(targets) = self.tables.get(&body.targets) {
            Arc::clone(targets)
        } else {
            let bytes = self.store.scene_data(&body.targets).ok_or_else(invalid)?;
            let targets: Vec<ParamRef> = crate::cbor::decode(bytes).map_err(|_| invalid())?;
            let targets: Arc<[ParamRef]> = targets.into();
            self.tables.insert(body.targets, Arc::clone(&targets));
            targets
        };
        if targets.len() != body.values.len() {
            return Err(invalid());
        }
        let content = SceneContent {
            values: (targets.iter().zip(body.values))
                .map(|(&target, value)| Setting { target, value })
                .collect(),
            preamps: body.preamps,
            names: body.names,
            members: body.members,
        };
        if content.counts() == scene.counts {
            Ok((content, body.targets))
        } else {
            Err(invalid())
        }
    }

    /// The content of `scene`'s body, checked: each parameter at most
    /// once and with a scene group, each strip's name and groups and each
    /// preamp at most once, names within [`crate::MAX_TEXT_BYTES`] and
    /// preamp gains in range. A body may name objects that the show no
    /// longer has.
    ///
    /// # Errors
    ///
    /// As [`SceneReader::content`], then the first rule that fails.
    pub fn checked(&mut self, scene: &Scene) -> Result<SceneContent, ModelError> {
        let (content, table) = self.read(scene)?;
        if !self.checked.contains(&table) {
            let mut targets = HashSet::new();
            for setting in &content.values {
                let target = setting.target;
                if !targets.insert(target) {
                    return Err(ModelError::DuplicateSetting {
                        scene: scene.id,
                        target,
                    });
                }
                if target.group().is_none() {
                    return Err(ModelError::NotSceneParam {
                        scene: scene.id,
                        target,
                    });
                }
            }
            self.checked.insert(table);
        }
        let strips = (content.names.iter().map(|setting| setting.strip))
            .chain(content.members.iter().map(|setting| setting.strip));
        let mut seen = HashSet::new();
        for (at, strip) in strips.enumerate() {
            if at == content.names.len() {
                seen.clear();
            }
            if !seen.insert(strip) {
                return Err(ModelError::DuplicateStripSetting {
                    scene: scene.id,
                    strip,
                });
            }
        }
        if let Some(name) =
            (content.names.iter()).find(|setting| setting.name.len() > crate::MAX_TEXT_BYTES)
        {
            return Err(ModelError::TextSize(
                u32::try_from(name.name.len()).unwrap_or(u32::MAX),
            ));
        }
        let mut preamps = HashSet::new();
        for setting in &content.preamps {
            if !preamps.insert(setting.preamp) {
                return Err(ModelError::DuplicateId(ObjectRef::Preamp(setting.preamp)));
            }
            if !crate::preamp::range::GAIN_DB.contains(&setting.gain_db) {
                return Err(ModelError::PreampRange(setting.preamp));
            }
        }
        Ok(content)
    }
}

/// The name and colour of one strip in a scene. CDDL `name-setting`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct NameSetting {
    /// Key 0: the strip.
    #[n(0)]
    pub strip: StripRef,
    /// Key 1: the name.
    #[n(1)]
    pub name: String,
    /// Key 2: the colour.
    #[n(2)]
    pub colour: Colour,
}

/// The groups of one strip in a scene: every DCA group and every mute
/// group that holds it. A group of the show that the lists do not name
/// does not hold the strip after a recall. CDDL `member-setting`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct MemberSetting {
    /// Key 0: the strip.
    #[n(0)]
    pub strip: StripRef,
    /// Key 1: its DCA groups, in show order.
    #[n(1)]
    pub dcas: Vec<DcaId>,
    /// Key 2: its mute groups, in show order.
    #[n(2)]
    pub mute_groups: Vec<MuteGroupId>,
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
    /// Key 3: the active cue list. Go, Next and Previous follow it; with
    /// none they follow scene numbers. Absent: none.
    #[cbor(n(3), default, skip_if = "Option::is_none")]
    pub list: Option<CueListId>,
    /// Key 4: the cue of the active list that Go recalls. While it is
    /// set, `next` is its scene. Absent: none.
    #[cbor(n(4), default, skip_if = "Option::is_none")]
    pub cue: Option<ListCueId>,
    /// Key 5: the cue of the active list that was recalled last. Absent:
    /// none, also after a recall of a scene that the list does not hold.
    #[cbor(n(5), default, skip_if = "Option::is_none")]
    pub last_cue: Option<ListCueId>,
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
/// The module documentation gives the timing rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecallPlan {
    /// Sets to apply at the start of the recall: continuous values (they
    /// ramp), switches that close a path, and switches that open a path
    /// whose acting level fades up.
    pub start: Vec<ParamSet>,
    /// Sets to apply at the end of the ramp: switches that open a path,
    /// switches that close a path whose acting level fades down, and every
    /// other discrete value.
    pub end: Vec<ParamSet>,
    /// The ramp time.
    pub ramp: Ramp,
}

impl Show {
    /// Captures the current values within `scope`. The order is fixed:
    /// channels, then buses, each as [`Show::strip_params`] lists them, then
    /// the groups as [`Show::group_params`] lists them. Solo and the cue bus
    /// are never captured. In a virtual soundcheck a channel's source is
    /// the one from before the mode.
    pub fn capture(&self, scope: &RecallScope) -> Vec<Setting> {
        let owners = self.owners();
        self.capture_order()
            .filter(|target| owners.in_scope(target, scope))
            .filter_map(|target| {
                // In a virtual soundcheck a scene stores the live source.
                let value = match self.soundcheck_value(&target) {
                    Some(value) => value,
                    None => self.param(&target).ok()?.0,
                };
                Some(Setting { target, value })
            })
            .collect()
    }

    /// Plans the recall of `scene` with the body `content`: the sets that
    /// bring each stored value inside the scene's scope and outside the
    /// show's recall safes back, in stored order. It skips values that are
    /// already current, and values whose object no longer exists or whose
    /// range has changed. A value that the show does not know
    /// ([`Show::known_value`]) is never current. In a virtual soundcheck it
    /// leaves every channel's source as it is. The module documentation
    /// gives the timing rule.
    pub fn plan_recall(&self, scene: &Scene, content: &SceneContent) -> RecallPlan {
        // Each set, and whether the parameter is continuous.
        let mut sets = Vec::new();
        let owners = self.owners();
        for setting in &content.values {
            let target = setting.target;
            let in_scope = owners.in_scope(&target, &scene.scope);
            let safe = owners.in_scope(&target, &self.safes);
            // In a virtual soundcheck no recall changes source A or B.
            if !in_scope || safe || self.soundcheck_holds(&target) {
                continue;
            }
            let Ok((_, spec)) = self.param(&target) else {
                continue;
            };
            let current = self.known_value(&target);
            if current == Some(setting.value) || spec.check(target, setting.value).is_err() {
                continue;
            }
            let ramp = (spec.can_ramp() && scene.ramp != Ramp::ZERO).then_some(scene.ramp);
            let set = ParamSet {
                target,
                value: setting.value,
                ramp,
            };
            sets.push((set, spec.can_ramp()));
        }
        // The fade rule (module documentation): the level of a path before
        // the recall, and after it with its sets and its membership.
        let after: HashMap<ParamRef, f32> = (sets.iter())
            .filter_map(|(set, _)| match set.value {
                ParamValue::Number(value) => Some((set.target, value)),
                _ => None,
            })
            .collect();
        let moves: HashMap<(StripRef, DcaId), bool> = (self.plan_member_recall(scene, content))
            .into_iter()
            .filter_map(|edit| match edit {
                Edit::SetMember {
                    group: GroupRef::Dca(dca),
                    strip,
                    member,
                } => Some(((strip, dca), member)),
                _ => None,
            })
            .collect();
        let before = |target: &ParamRef| match self.known_value(target) {
            Some(ParamValue::Number(value)) => value,
            _ => f32::NEG_INFINITY,
        };
        let fades = |path: Path, up: bool| {
            let from = self.acting_level(path, &before, &|dca, strip| dca.members.contains(&strip));
            let to = self.acting_level(
                path,
                &|target| after.get(target).copied().unwrap_or_else(|| before(target)),
                &|dca, strip| {
                    (moves.get(&(strip, dca.id)).copied())
                        .unwrap_or_else(|| dca.members.contains(&strip))
                },
            );
            scene.ramp != Ramp::ZERO && if up { to > from } else { to < from }
        };
        let mut plan = RecallPlan {
            ramp: scene.ramp,
            ..RecallPlan::default()
        };
        for (set, continuous) in &sets {
            let at_start = match gate(&set.target, set.value) {
                Some((path, opens)) => opens == path.is_some_and(|path| fades(path, opens)),
                None => *continuous,
            };
            if at_start {
                plan.start.push(*set);
            } else {
                plan.end.push(*set);
            }
        }
        plan
    }

    /// Every parameter that a scene can store, in capture order.
    pub(crate) fn capture_order(&self) -> impl Iterator<Item = ParamRef> + '_ {
        self.strips()
            .flat_map(|strip| self.strip_params(strip.strip_ref()))
            .chain(self.group_params())
    }

    /// True if `scope` holds `target`. For a value of an FX instance that
    /// an FX rule names, that rule decides. Else it is the group of
    /// `target` on the strip that holds it, or, for a group parameter,
    /// [`RecallScope::holds_groups`].
    pub fn in_scope(&self, target: &ParamRef, scope: &RecallScope) -> bool {
        scope_holds(target, self.owner(target), scope)
    }

    /// The owner of every FX instance, for many scope checks in a row
    /// ([`Owners::in_scope`]): [`Show::owner`] searches the strips for an
    /// instance each time.
    pub fn owners(&self) -> Owners<'_> {
        let fx = (self.strips())
            .flat_map(|strip| {
                let at = strip.strip_ref();
                strip.inserts().iter().flatten().map(move |fx| (*fx, at))
            })
            .collect();
        Owners { show: self, fx }
    }
}

/// The strip of each FX instance of a show ([`Show::owners`]).
pub struct Owners<'a> {
    show: &'a Show,
    fx: HashMap<FxId, StripRef>,
}

impl Owners<'_> {
    /// As [`Show::in_scope`].
    pub fn in_scope(&self, target: &ParamRef, scope: &RecallScope) -> bool {
        let owner = match target.fx() {
            Some(fx) => self.fx.get(&fx).copied(),
            None => self.show.owner(target),
        };
        scope_holds(target, owner, scope)
    }
}

/// True if `scope` holds `target`, whose strip is `owner`: the rule of
/// [`Show::in_scope`].
fn scope_holds(target: &ParamRef, owner: Option<StripRef>, scope: &RecallScope) -> bool {
    if let Some(rule) = target.fx().and_then(|fx| scope.fx_rule(fx)) {
        return target
            .group()
            .is_some_and(|group| rule.groups.contains(group));
    }
    match (owner, target.group()) {
        (_, Some(ParamGroup::Groups)) => scope.holds_groups(),
        (Some(strip), Some(group)) => scope.contains(strip, group),
        _ => false,
    }
}

/// The path that a switch gates, for the fade rule.
#[derive(Clone, Copy)]
enum Path {
    /// A strip, through its mute.
    Strip(StripRef),
    /// The members of a DCA, through its mute.
    Dca(DcaId),
    /// A send, through its on switch.
    Send(StripRef, BusId),
}

/// For a switch that gates a path (a strip or DCA mute, a mute group, a
/// send's on): the path, if it has a level (a mute group has none), and
/// true if the set of `value` opens the path. `None` for every other
/// target.
fn gate(target: &ParamRef, value: ParamValue) -> Option<(Option<Path>, bool)> {
    let ParamValue::Switch(on) = value else {
        return None;
    };
    Some(match *target {
        ParamRef::Channel(id, ChannelParam::Mute) => {
            (Some(Path::Strip(StripRef::Channel(id))), !on)
        }
        ParamRef::Bus(id, BusParam::Mute) => (Some(Path::Strip(StripRef::Bus(id))), !on),
        ParamRef::DcaMute(id) => (Some(Path::Dca(id)), !on),
        ParamRef::MuteGroup(_) => (None, !on),
        ParamRef::Send {
            from,
            to,
            param: SendParam::On,
        } => (Some(Path::Send(from, to)), on),
        _ => return None,
    })
}

impl Show {
    /// The acting level of `path` in dB, from the fader values `level` and
    /// the DCA membership `holds`: a strip's fader plus the faders of the
    /// DCAs that hold it, a DCA's fader, or a send's level plus the fader of
    /// its bus.
    fn acting_level(
        &self,
        path: Path,
        level: &dyn Fn(&ParamRef) -> f32,
        holds: &dyn Fn(&Dca, StripRef) -> bool,
    ) -> f32 {
        match path {
            Path::Strip(strip) => {
                let fader = match strip {
                    StripRef::Channel(id) => ParamRef::Channel(id, ChannelParam::Fader),
                    StripRef::Bus(id) => ParamRef::Bus(id, BusParam::Fader),
                };
                let dcas = (self.dcas.iter())
                    .filter(|dca| holds(dca, strip))
                    .map(|dca| level(&ParamRef::DcaFader(dca.id)));
                combined_fader_db(level(&fader), dcas)
            }
            Path::Dca(id) => level(&ParamRef::DcaFader(id)),
            Path::Send(from, to) => {
                let send = ParamRef::Send {
                    from,
                    to,
                    param: SendParam::Level,
                };
                combined_fader_db(level(&send), [level(&ParamRef::Bus(to, BusParam::Fader))])
            }
        }
    }

    /// The mute that each strip must keep during the ramp of a recall,
    /// where the show at the start of the ramp would give another one
    /// (module documentation, "Mute holds"). `edits` are the recall's
    /// membership edits, `start` and `end` its sets ([`RecallPlan`]), and
    /// `before` the mute that acts on a strip just before the recall (the
    /// show's, or a hold of an earlier recall that still runs).
    pub fn mute_holds(
        &self,
        edits: &[Edit],
        start: &[ParamSet],
        end: &[ParamSet],
        before: &dyn Fn(StripRef) -> bool,
    ) -> Vec<(StripRef, bool)> {
        let switches = |sets: &[&[ParamSet]]| -> HashMap<ParamRef, bool> {
            (sets.iter().flat_map(|sets| sets.iter()))
                .filter_map(|set| match set.value {
                    ParamValue::Switch(on) => Some((set.target, on)),
                    _ => None,
                })
                .collect()
        };
        let moves: HashMap<(StripRef, GroupRef), bool> = (edits.iter())
            .filter_map(|edit| match *edit {
                Edit::SetMember {
                    group,
                    strip,
                    member,
                } => Some(((strip, group), member)),
                _ => None,
            })
            .collect();
        let at_start = switches(&[start]);
        let at_end = switches(&[start, end]);
        let none = HashMap::new();
        let mut holds = Vec::new();
        for strip in self.strips().map(Strip::strip_ref) {
            let after = self.staged_mute(strip, &at_end, &moves);
            let ramp = self.staged_mute(strip, &at_start, &moves);
            let was = before(strip);
            let hold = if was == after {
                // Muted (or open) before and after: so during the ramp.
                was
            } else if was {
                // It opens. A membership change opens it at the end, as a
                // switch that opens a path; a fade opens it at the start.
                self.staged_mute(strip, &at_start, &none)
            } else {
                // It closes: at the start, or at the end of a fade-out.
                ramp
            };
            if hold != ramp {
                holds.push((strip, hold));
            }
        }
        holds
    }

    /// The acting mute of `strip` ([`Show::mutes`]) with the switch values
    /// `switches` and the membership changes `moves` in place of the
    /// show's. A recall never changes a solo, so solo in place is the
    /// show's.
    fn staged_mute(
        &self,
        strip: StripRef,
        switches: &HashMap<ParamRef, bool>,
        moves: &HashMap<(StripRef, GroupRef), bool>,
    ) -> bool {
        let switch = |target: ParamRef, now: bool| switches.get(&target).copied().unwrap_or(now);
        let member =
            |group: GroupRef, now: bool| moves.get(&(strip, group)).copied().unwrap_or(now);
        let own = match strip {
            StripRef::Channel(id) => (self.channel(id).ok())
                .is_some_and(|ch| switch(ParamRef::Channel(id, ChannelParam::Mute), ch.mute)),
            StripRef::Bus(id) => (self.bus(id).ok())
                .is_some_and(|bus| switch(ParamRef::Bus(id, BusParam::Mute), bus.mute)),
        };
        let dcas = (self.dcas.iter()).any(|dca| {
            member(GroupRef::Dca(dca.id), dca.members.contains(&strip))
                && switch(ParamRef::DcaMute(dca.id), dca.mute)
        });
        let groups = (self.mute_groups.iter()).any(|group| {
            member(GroupRef::Mute(group.id), group.members.contains(&strip))
                && switch(ParamRef::MuteGroup(group.id), group.on)
        });
        own || dcas || groups || self.sip_mutes(strip).is_some()
    }
}

impl Scene {
    /// A scene with the body `body` (and its counts), not locked and with
    /// no notes.
    pub fn new(
        id: SceneId,
        number: u16,
        name: impl Into<String>,
        ramp: Ramp,
        scope: RecallScope,
        (body, counts): (StateRef, SceneCounts),
    ) -> Self {
        Self {
            id,
            number,
            name: name.into(),
            ramp,
            stored: Some(Stored::of(&scope)),
            scope,
            notes: String::new(),
            locked: false,
            body,
            counts,
            actions: Vec::new(),
            sends: Vec::new(),
        }
    }
}

impl Show {
    /// What a scene with `scope` stores now: the body of a new scene.
    pub fn capture_content(&self, scope: &RecallScope) -> SceneContent {
        SceneContent {
            values: self.capture(scope),
            preamps: self.capture_preamps(scope),
            names: self.capture_names(scope),
            members: self.capture_members(scope),
        }
    }

    /// A scene that stores the current values within `scope`, with its
    /// body in this show's own scene data (the document form). The engine
    /// writes bodies to its store instead. The scene is not added.
    ///
    /// # Errors
    ///
    /// As [`SceneContent::write`].
    pub fn capture_scene(
        &mut self,
        id: SceneId,
        number: u16,
        name: impl Into<String>,
        ramp: Ramp,
        scope: RecallScope,
    ) -> Result<Scene, ModelError> {
        let body = self.capture_content(&scope).write(&mut self.scene_data)?;
        Ok(Scene::new(id, number, name, ramp, scope, body))
    }

    /// The body of `scene` from this show's own scene data.
    ///
    /// # Errors
    ///
    /// As [`SceneReader::content`]: the running show of an engine holds
    /// no scene data.
    pub fn scene_content(&self, scene: &Scene) -> Result<SceneContent, ModelError> {
        SceneReader::new(&self.scene_data).content(scene)
    }

    /// Checks the scene data of a show document: every scene's body and
    /// table are there and pass [`SceneReader::checked`], and they hold at
    /// most [`MAX_SHOW_SCENE_BYTES`] together. Items that no scene names
    /// go.
    ///
    /// # Errors
    ///
    /// The first rule that fails.
    pub fn check_scene_data(&mut self) -> Result<(), ModelError> {
        {
            let mut reader = SceneReader::new(&self.scene_data);
            for scene in &self.scenes {
                reader.checked(scene)?;
            }
        }
        let bodies = self.scenes.iter().map(|scene| scene.body);
        let named: HashSet<StateRef> = scene_data_names(&self.scene_data, bodies)?
            .into_iter()
            .collect();
        self.scene_data.retain(&named);
        Ok(())
    }

    /// Checks that `scene`, in place of the scene with its ID, keeps a
    /// locked scene's scope and body.
    pub(crate) fn check_put_scene(&self, scene: &Scene) -> Result<(), ModelError> {
        match self.scene(scene.id) {
            Ok(old)
                if old.locked
                    && (old.scope != scene.scope
                        || old.body != scene.body
                        || old.counts != scene.counts
                        || old.stored != scene.stored) =>
            {
                Err(ModelError::SceneLocked(scene.id))
            }
            _ => Ok(()),
        }
    }

    /// The name and colour of each strip whose [`ParamGroup::Names`]
    /// `scope` holds, in strip order.
    pub fn capture_names(&self, scope: &RecallScope) -> Vec<NameSetting> {
        (self.strips())
            .filter(|strip| scope.contains(strip.strip_ref(), ParamGroup::Names))
            .filter_map(|strip| self.name_setting(strip.strip_ref()))
            .collect()
    }

    /// The groups of each strip whose [`ParamGroup::Membership`] `scope`
    /// holds, in strip order.
    pub fn capture_members(&self, scope: &RecallScope) -> Vec<MemberSetting> {
        (self.strips().map(Strip::strip_ref))
            .filter(|strip| scope.contains(*strip, ParamGroup::Membership))
            .filter_map(|strip| self.member_setting(strip))
            .collect()
    }

    /// The name and colour of `strip` now. `None` if it does not exist.
    pub fn name_setting(&self, strip: StripRef) -> Option<NameSetting> {
        let view = self.strip(strip).ok()?;
        Some(NameSetting {
            strip,
            name: view.name().to_owned(),
            colour: view.colour(),
        })
    }

    /// The DCA and mute groups of `strip` now. `None` if it does not
    /// exist.
    pub fn member_setting(&self, strip: StripRef) -> Option<MemberSetting> {
        self.strip(strip).ok()?;
        Some(MemberSetting {
            strip,
            dcas: self.dcas_of(strip).map(|dca| dca.id).collect(),
            mute_groups: (self.mute_groups.iter())
                .filter(|group| group.members.contains(&strip))
                .map(|group| group.id)
                .collect(),
        })
    }

    /// True if a recall of `scene` changes `group` of `strip`: the scene's
    /// scope holds it and the recall safes do not.
    fn recalls(&self, scene: &Scene, strip: StripRef, group: ParamGroup) -> bool {
        scene.scope.contains(strip, group) && !self.safes.contains(strip, group)
    }

    /// The edits that recall the names and colours that the body
    /// `content` of `scene` holds: a `RenameStrip` or `SetColour` for each
    /// stored value that differs from the show's, inside the scene's scope
    /// and outside the recall safes. A strip that no longer exists is
    /// skipped.
    pub fn plan_name_recall(&self, scene: &Scene, content: &SceneContent) -> Vec<Edit> {
        let mut edits = Vec::new();
        for setting in &content.names {
            let Ok(view) = self.strip(setting.strip) else {
                continue;
            };
            if !self.recalls(scene, setting.strip, ParamGroup::Names) {
                continue;
            }
            if view.name() != setting.name {
                edits.push(Edit::RenameStrip {
                    strip: setting.strip,
                    name: setting.name.clone(),
                });
            }
            if view.colour() != setting.colour {
                edits.push(Edit::SetColour {
                    strip: setting.strip,
                    colour: setting.colour,
                });
            }
        }
        edits
    }

    /// The edits that recall the membership that the body `content` of
    /// `scene` holds: a `SetMember` for each DCA and mute group of the
    /// show whose membership of a stored strip differs from the scene's,
    /// inside the scene's scope and outside the recall safes. A group that
    /// the scene names but the show no longer has is skipped, and a group
    /// that the scene does not name loses the strip. A strip that no
    /// longer exists is skipped.
    pub fn plan_member_recall(&self, scene: &Scene, content: &SceneContent) -> Vec<Edit> {
        let mut edits = Vec::new();
        for setting in &content.members {
            let strip = setting.strip;
            if self.strip(strip).is_err() || !self.recalls(scene, strip, ParamGroup::Membership) {
                continue;
            }
            let dcas = (self.dcas.iter()).map(|dca| {
                let wanted = setting.dcas.contains(&dca.id);
                (GroupRef::Dca(dca.id), dca.members.contains(&strip), wanted)
            });
            let groups = (self.mute_groups.iter()).map(|group| {
                let wanted = setting.mute_groups.contains(&group.id);
                (
                    GroupRef::Mute(group.id),
                    group.members.contains(&strip),
                    wanted,
                )
            });
            edits.extend(
                dcas.chain(groups)
                    .filter(|(_, member, wanted)| member != wanted)
                    .map(|(group, _, member)| Edit::SetMember {
                        group,
                        strip,
                        member,
                    }),
            );
        }
        edits
    }

    /// The `PutScene` edits of `Edit::UpdateFxInScenes`: a [`Capture`] of
    /// the FX instance `fx` (bypass, parameters, plug-in values) into each
    /// scene in `scenes`, or into every scene that is not locked when
    /// `scenes` is empty. A scope does not change, so a scene whose scope
    /// does not hold the instance keeps the values but does not recall
    /// them. The new bodies go to `store`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for a missing FX instance or a missing
    /// named scene, [`ModelError::SceneLocked`] for a named scene that is
    /// locked, and [`ModelError::SceneData`] for a body that `store` does
    /// not hold.
    pub fn update_fx_edits<S: SceneStore + ?Sized>(
        &self,
        fx: FxId,
        scenes: &[SceneId],
        store: &mut S,
    ) -> Result<Vec<Edit>, ModelError> {
        self.fx(fx)?;
        let set = if scenes.is_empty() {
            SceneSet::All
        } else {
            SceneSet::Only(scenes.to_vec())
        };
        let chosen = self.capture_scenes(&set)?;
        let part = RecallScope(vec![ScopeRule {
            strips: StripSet::Fx(fx),
            groups: GroupSet::INSERTS,
        }]);
        let heads = Capture::new(self, part, None).run(&chosen, store)?;
        Ok(heads.into_iter().map(Edit::PutScene).collect())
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
