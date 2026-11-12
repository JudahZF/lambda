//! DCA groups, mute groups and the solo rules of the cue bus.
//!
//! A DCA group and a mute group control the fader and the mute of their
//! member strips. They have no audio path of their own. Membership is
//! structure (edits); the DCA fader, the DCA mute and the mute group switch
//! are parameters, and scenes store them in [`ParamGroup::Groups`]
//! (`spec/dsp/base.md`, "DCA groups and mute groups", gives the sound).
//!
//! [`ParamGroup::Groups`]: crate::ParamGroup::Groups

use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::id::{DcaId, GroupRef, MuteGroupId, ObjectRef, StripRef};
use crate::param::{ParamRef, ParamSet, ParamValue, ValueSpec};
use crate::show::Show;
use crate::strip::{Colour, Solo, Strip};

/// The most DCA groups in a show.
pub const MAX_DCAS: usize = 24;
/// The most mute groups in a show.
pub const MAX_MUTE_GROUPS: usize = 16;

/// A DCA group: one fader and one mute for its member strips. CDDL `dca`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Dca {
    /// Key 0: the ID.
    #[n(0)]
    pub id: DcaId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the colour.
    #[n(2)]
    pub colour: Colour,
    /// Key 3: the member strips, each at most once. A strip may be in
    /// several DCA groups.
    #[n(3)]
    pub members: Vec<StripRef>,
    /// Key 4: the fader in dB (see [`crate::range::FADER_DB`]).
    #[cbor(n(4), with = "crate::cbor::float")]
    pub fader_db: f32,
    /// Key 5: true if muted. It mutes every member.
    #[n(5)]
    pub mute: bool,
}

impl Dca {
    /// A new DCA group with no members, its fader at 0 dB and no mute.
    pub fn new(id: DcaId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            colour: Colour::default(),
            members: Vec::new(),
            fader_db: 0.0,
            mute: false,
        }
    }
}

/// A mute group: one switch that mutes its member strips. CDDL
/// `mute-group`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct MuteGroup {
    /// Key 0: the ID.
    #[n(0)]
    pub id: MuteGroupId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the member strips, each at most once.
    #[n(2)]
    pub members: Vec<StripRef>,
    /// Key 3: true while the group mutes its members.
    #[n(3)]
    pub on: bool,
}

impl MuteGroup {
    /// A new mute group with no members, off.
    pub fn new(id: MuteGroupId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            members: Vec::new(),
            on: false,
        }
    }
}

/// How a new solo acts on the other solos. CDDL `solo-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum SoloMode {
    /// Solos add up.
    #[default]
    #[n(0)]
    Additive,
    /// A new solo clears every other solo. The engine enforces it.
    #[n(1)]
    Exclusive,
}

/// The fader dB that acts on a strip: its own fader `own` plus the fader of
/// each of its DCA groups, in show order. The sum is in `f64`, rounded
/// once to `f32`. With no DCA it is `own`, unchanged.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the sum rounds once to f32, as spec/dsp/base.md says"
)]
pub fn combined_fader_db(own: f32, dcas: impl IntoIterator<Item = f32>) -> f32 {
    dcas.into_iter()
        .fold(f64::from(own), |sum, db| sum + f64::from(db)) as f32
}

impl Show {
    /// The DCA group with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn dca(&self, id: DcaId) -> Result<&Dca, ModelError> {
        self.dcas
            .iter()
            .find(|dca| dca.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Dca(id)))
    }

    /// The mute group with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn mute_group(&self, id: MuteGroupId) -> Result<&MuteGroup, ModelError> {
        self.mute_groups
            .iter()
            .find(|group| group.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::MuteGroup(id)))
    }

    /// The members of `group`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn members(&self, group: GroupRef) -> Result<&[StripRef], ModelError> {
        match group {
            GroupRef::Dca(id) => self.dca(id).map(|dca| &dca.members[..]),
            GroupRef::Mute(id) => self.mute_group(id).map(|group| &group.members[..]),
        }
    }

    /// The operator name of `group`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn group_name(&self, group: GroupRef) -> Result<&str, ModelError> {
        match group {
            GroupRef::Dca(id) => self.dca(id).map(|dca| &dca.name[..]),
            GroupRef::Mute(id) => self.mute_group(id).map(|group| &group.name[..]),
        }
    }

    /// The DCA groups that hold `strip`, in show order.
    pub fn dcas_of(&self, strip: StripRef) -> impl Iterator<Item = &Dca> {
        self.dcas
            .iter()
            .filter(move |dca| dca.members.contains(&strip))
    }

    /// The groups that mute `strip` now: each muted DCA group that holds
    /// it, then each mute group that is on and holds it, in show order.
    /// The strip's own mute is not in the list.
    pub fn muted_by(&self, strip: StripRef) -> Vec<GroupRef> {
        let dcas = self
            .dcas_of(strip)
            .filter(|dca| dca.mute)
            .map(|dca| GroupRef::Dca(dca.id));
        let groups = (self.mute_groups.iter())
            .filter(|group| group.on && group.members.contains(&strip))
            .map(|group| GroupRef::Mute(group.id));
        dcas.chain(groups).collect()
    }

    /// The fader dB that acts on `strip`: [`combined_fader_db`] of its own
    /// fader and its DCA groups. `None` if the strip does not exist.
    pub fn acting_fader_db(&self, strip: StripRef) -> Option<f32> {
        let own = match strip {
            StripRef::Channel(id) => self.channel(id).ok()?.fader_db,
            StripRef::Bus(id) => self.bus(id).ok()?.fader_db,
        };
        Some(combined_fader_db(
            own,
            self.dcas_of(strip).map(|dca| dca.fader_db),
        ))
    }

    /// True if `strip` is muted: by its own mute or by a group. False if
    /// the strip does not exist.
    pub fn acting_mute(&self, strip: StripRef) -> bool {
        let own = match strip {
            StripRef::Channel(id) => self.channel(id).is_ok_and(|ch| ch.mute),
            StripRef::Bus(id) => self.bus(id).is_ok_and(|bus| bus.mute),
        };
        own || !self.muted_by(strip).is_empty()
    }

    /// The sets that the solo mode adds to `sets`: in exclusive mode, the
    /// last set that turns a solo on keeps its strip soloed and turns every
    /// other solo off. The extra sets come after `sets`, in strip order, so
    /// they apply in the same commit; a strip that `sets` already turns off
    /// gets none. Empty in additive mode, and when no set turns a solo on.
    pub fn solo_rule(&self, sets: &[ParamSet]) -> Vec<ParamSet> {
        let solo_of = |set: &ParamSet| match (set.target, set.value) {
            (ParamRef::Solo(strip), ParamValue::Solo(solo)) => Some((strip, solo)),
            _ => None,
        };
        let kept = sets
            .iter()
            .rev()
            .filter_map(solo_of)
            .find_map(|(strip, solo)| (solo != Solo::Off).then_some(strip));
        let (SoloMode::Exclusive, Some(kept)) = (self.cue.solo_mode, kept) else {
            return Vec::new();
        };
        let after = |strip: StripRef| {
            (sets.iter().rev().filter_map(solo_of))
                .find_map(|(set, solo)| (set == strip).then_some(solo))
                .unwrap_or_else(|| self.solo(strip))
        };
        (self.strips())
            .map(Strip::strip_ref)
            .filter(|strip| *strip != kept && after(*strip) != Solo::Off)
            .map(solo_off)
            .collect()
    }

    /// The sets that turn every solo off, in strip order. Empty when no
    /// strip is soloed.
    pub fn clear_solo(&self) -> Vec<ParamSet> {
        (self.strips())
            .map(Strip::strip_ref)
            .filter(|strip| self.solo(*strip) != Solo::Off)
            .map(solo_off)
            .collect()
    }

    /// The solo state of `strip`; off for a strip that does not exist.
    pub fn solo(&self, strip: StripRef) -> Solo {
        match strip {
            StripRef::Channel(id) => self.channel(id).map_or(Solo::Off, |ch| ch.solo),
            StripRef::Bus(id) => self.bus(id).map_or(Solo::Off, |bus| bus.solo),
        }
    }

    /// The current value of a group parameter and the values that it
    /// accepts.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for a missing group, and
    /// [`ModelError::NoSuchParam`] for a parameter of no group.
    pub(crate) fn group_param(
        &self,
        target: &ParamRef,
    ) -> Result<(ParamValue, ValueSpec), ModelError> {
        Ok(match *target {
            ParamRef::DcaFader(id) => (
                ParamValue::Number(self.dca(id)?.fader_db),
                ValueSpec::Number {
                    range: crate::range::FADER_DB,
                    whole: false,
                },
            ),
            ParamRef::DcaMute(id) => (ParamValue::Switch(self.dca(id)?.mute), ValueSpec::Switch),
            ParamRef::MuteGroup(id) => (
                ParamValue::Switch(self.mute_group(id)?.on),
                ValueSpec::Switch,
            ),
            _ => return Err(ModelError::NoSuchParam(*target)),
        })
    }

    /// Checks the groups: their counts, members that exist and occur once,
    /// and the DCA fader range.
    pub(crate) fn check_groups(&self) -> Result<(), ModelError> {
        if self.dcas.len() > MAX_DCAS {
            return Err(ModelError::TooManyDcas(count(self.dcas.len())));
        }
        if self.mute_groups.len() > MAX_MUTE_GROUPS {
            return Err(ModelError::TooManyMuteGroups(count(self.mute_groups.len())));
        }
        let groups = (self.dcas.iter().map(|dca| GroupRef::Dca(dca.id)))
            .chain(self.mute_groups.iter().map(|g| GroupRef::Mute(g.id)));
        for group in groups {
            let members = self.members(group)?;
            for (index, strip) in members.iter().enumerate() {
                if self.strip(*strip).is_err() {
                    return Err(ModelError::Dangling {
                        from: group.into(),
                        to: (*strip).into(),
                    });
                }
                if members[..index].contains(strip) {
                    return Err(ModelError::DuplicateMember {
                        group,
                        strip: *strip,
                    });
                }
            }
        }
        for dca in &self.dcas {
            let target = ParamRef::DcaFader(dca.id);
            let (value, spec) = self.param(&target)?;
            spec.check(target, value)?;
        }
        Ok(())
    }
}

/// The set that turns the solo of `strip` off.
const fn solo_off(strip: StripRef) -> ParamSet {
    ParamSet {
        target: ParamRef::Solo(strip),
        value: ParamValue::Solo(Solo::Off),
        ramp: None,
    }
}

/// A list length for an error.
fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}
