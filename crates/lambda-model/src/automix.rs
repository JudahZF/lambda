//! Automix groups: automatic microphone mixers in gain-sharing or NOM mode
//! (`spec/dsp/automix.md`).
//!
//! A group holds channels as members, each at most once, and a channel is
//! in at most one group. Membership, the mode and the monitor switch are
//! structure (edits); the group's on switch, NOM threshold and NOM step and
//! each member's weight, bypass and chair are parameters. Scenes store the
//! group values in [`ParamGroup::Groups`] (they belong to no strip) and a
//! member's values in [`ParamGroup::Inserts`] of its channel (the strip's
//! processing).
//!
//! [`ParamGroup::Groups`]: crate::ParamGroup::Groups
//! [`ParamGroup::Inserts`]: crate::ParamGroup::Inserts

use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::id::{AutomixGroupId, ChannelId, ObjectRef};
use crate::param::{ParamRef, ValueSpec};
use crate::show::Show;

/// The most automix groups in a show.
pub const MAX_AUTOMIX_GROUPS: usize = 4;
/// The most members of one automix group.
pub const MAX_AUTOMIX_MEMBERS: usize = 64;

/// How an automix group sets the gains of its members. CDDL
/// `automix-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum AutomixMode {
    /// Each member's gain is its share of the summed level.
    #[default]
    #[n(0)]
    GainSharing,
    /// A gate per member, and an attenuation by the number of open
    /// microphones.
    #[n(1)]
    Nom,
}

/// A parameter of an automix group. CDDL `automix-group-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum AutomixGroupParam {
    /// The on switch. Off, every member passes at unity.
    #[n(0)]
    On,
    /// The NOM gate threshold in dB below the loudest member (see
    /// [`lambda_catalogue::automix::THRESHOLD_DB`]).
    #[n(1)]
    Threshold,
    /// The NOM step in dB for each doubling of open microphones (see
    /// [`lambda_catalogue::automix::NOM_STEP_DB`]).
    #[n(2)]
    NomStep,
}

/// A parameter of an automix member. CDDL `automix-member-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum AutomixMemberParam {
    /// The weight in dB (see [`lambda_catalogue::automix::WEIGHT_DB`]).
    #[n(0)]
    Weight,
    /// True while the member passes at unity and is not in the sum.
    #[n(1)]
    Bypass,
    /// True for a chair member (NOM): while it is open, it closes the
    /// others.
    #[n(2)]
    Chair,
}

/// One member of an automix group. CDDL `automix-member`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct AutomixMember {
    /// Key 0: the channel.
    #[n(0)]
    pub channel: ChannelId,
    /// Key 1: the weight in dB. Absent in the document at 0 dB.
    #[cbor(n(1), with = "crate::cbor::float", skip_if = "crate::cbor::is_default")]
    pub weight_db: f32,
    /// Key 2: the bypass. Absent in the document while false.
    #[cbor(n(2), skip_if = "crate::cbor::is_default")]
    pub bypass: bool,
    /// Key 3: true for a chair member (NOM mode). Absent in the document
    /// while false.
    #[cbor(n(3), default, skip_if = "crate::cbor::is_default")]
    pub chair: bool,
}

impl AutomixMember {
    /// A member at 0 dB weight, not bypassed.
    pub const fn new(channel: ChannelId) -> Self {
        Self {
            channel,
            weight_db: 0.0,
            bypass: false,
            chair: false,
        }
    }
}

/// An automix group. CDDL `automix-group`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct AutomixGroup {
    /// Key 0: the ID.
    #[n(0)]
    pub id: AutomixGroupId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: true while the group shares the gain of its members. Off,
    /// every member passes at unity.
    #[n(2)]
    pub on: bool,
    /// Key 3: the members, in operator order. At most
    /// [`MAX_AUTOMIX_MEMBERS`].
    #[n(3)]
    pub members: Vec<AutomixMember>,
    /// Key 4: the mode. Absent in the document for gain sharing.
    #[cbor(n(4), default, skip_if = "crate::cbor::is_default")]
    pub mode: AutomixMode,
    /// Key 5: "Automix the monitor sends too": true if the pre-fader taps
    /// of the members (pre-fader sends, PFL, pre-fader direct outputs and
    /// keys) have the automix gain. False (absent in the document), they
    /// take the signal before it.
    #[cbor(n(5), default, skip_if = "crate::cbor::is_default")]
    pub monitors: bool,
    /// Key 6: the NOM gate threshold, dB below the loudest member.
    #[cbor(n(6), with = "crate::cbor::float")]
    pub threshold_db: f32,
    /// Key 7: the NOM step, dB for each doubling of open microphones.
    #[cbor(n(7), with = "crate::cbor::float")]
    pub nom_step_db: f32,
}

impl AutomixGroup {
    /// A new group with no members, on, in gain sharing, with the monitor
    /// sends outside it and the default NOM values.
    pub fn new(id: AutomixGroupId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            on: true,
            members: Vec::new(),
            mode: AutomixMode::GainSharing,
            monitors: false,
            threshold_db: lambda_catalogue::automix::DEFAULT_THRESHOLD_DB,
            nom_step_db: lambda_catalogue::automix::DEFAULT_NOM_STEP_DB,
        }
    }
}

impl Show {
    /// The automix group with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn automix_group(&self, id: AutomixGroupId) -> Result<&AutomixGroup, ModelError> {
        self.automix
            .iter()
            .find(|group| group.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::AutomixGroup(id)))
    }

    /// The automix group of `channel` and its member entry, if it is a
    /// member.
    pub fn automix_of(&self, channel: ChannelId) -> Option<(&AutomixGroup, &AutomixMember)> {
        self.automix.iter().find_map(|group| {
            let member = group.members.iter().find(|m| m.channel == channel)?;
            Some((group, member))
        })
    }

    /// The parameters of the automix groups in a fixed order: each group's
    /// on switch, threshold and step, in show order.
    pub fn automix_params(&self) -> impl Iterator<Item = ParamRef> + '_ {
        self.automix.iter().flat_map(|group| {
            [
                AutomixGroupParam::On,
                AutomixGroupParam::Threshold,
                AutomixGroupParam::NomStep,
            ]
            .map(|param| ParamRef::AutomixGroup(group.id, param))
        })
    }

    /// The current value of an automix parameter and the values that it
    /// accepts.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for a missing group or channel, and
    /// [`ModelError::NoSuchParam`] for a channel that is no member.
    pub(crate) fn automix_param(
        &self,
        target: &ParamRef,
    ) -> Result<(crate::ParamValue, ValueSpec), ModelError> {
        use crate::ParamValue::{Number, Switch};
        let number = |range| ValueSpec::Number {
            range,
            whole: false,
        };
        Ok(match *target {
            ParamRef::AutomixGroup(id, param) => {
                let group = self.automix_group(id)?;
                match param {
                    AutomixGroupParam::On => (Switch(group.on), ValueSpec::Switch),
                    AutomixGroupParam::Threshold => (
                        Number(group.threshold_db),
                        number(lambda_catalogue::automix::THRESHOLD_DB),
                    ),
                    AutomixGroupParam::NomStep => (
                        Number(group.nom_step_db),
                        number(lambda_catalogue::automix::NOM_STEP_DB),
                    ),
                }
            }
            ParamRef::AutomixMember(channel, param) => {
                self.channel(channel)?;
                let (_, member) = self
                    .automix_of(channel)
                    .ok_or(ModelError::NoSuchParam(*target))?;
                match param {
                    AutomixMemberParam::Weight => (
                        Number(member.weight_db),
                        number(lambda_catalogue::automix::WEIGHT_DB),
                    ),
                    AutomixMemberParam::Bypass => (Switch(member.bypass), ValueSpec::Switch),
                    AutomixMemberParam::Chair => (Switch(member.chair), ValueSpec::Switch),
                }
            }
            _ => return Err(ModelError::NoSuchParam(*target)),
        })
    }

    /// The member entry of `channel`, for change.
    pub(crate) fn automix_member_mut(&mut self, channel: ChannelId) -> Option<&mut AutomixMember> {
        (self.automix.iter_mut())
            .flat_map(|group| group.members.iter_mut())
            .find(|member| member.channel == channel)
    }

    /// Makes `channel` a member of group `id` (moved from any other group,
    /// with its weight and bypass) or not. A channel that already is (or is
    /// not) a member stays so.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for a missing group.
    pub(crate) fn set_automix_member(
        &mut self,
        id: AutomixGroupId,
        channel: ChannelId,
        member: bool,
    ) -> Result<(), ModelError> {
        self.automix_group(id)?;
        let entry = self
            .automix_of(channel)
            .map(|(group, entry)| (group.id, *entry));
        if entry.is_some_and(|(group, _)| group == id) == member {
            return Ok(());
        }
        for group in &mut self.automix {
            group.members.retain(|m| m.channel != channel);
            if member && group.id == id {
                (group.members).push(entry.map_or_else(|| AutomixMember::new(channel), |e| e.1));
            }
        }
        Ok(())
    }

    /// Checks the automix groups: their count, the member count of each,
    /// members that exist and are in one group once, the NOM values and
    /// the weights.
    pub(crate) fn check_automix(&self) -> Result<(), ModelError> {
        if self.automix.len() > MAX_AUTOMIX_GROUPS {
            return Err(ModelError::TooManyAutomixGroups(
                u32::try_from(self.automix.len()).unwrap_or(u32::MAX),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for group in &self.automix {
            if group.members.len() > MAX_AUTOMIX_MEMBERS {
                return Err(ModelError::AutomixMembers(group.id));
            }
            for param in [AutomixGroupParam::Threshold, AutomixGroupParam::NomStep] {
                let target = ParamRef::AutomixGroup(group.id, param);
                let (value, spec) = self.param(&target)?;
                spec.check(target, value)?;
            }
            for member in &group.members {
                self.channel(member.channel)
                    .map_err(|_| ModelError::Dangling {
                        from: ObjectRef::AutomixGroup(group.id),
                        to: ObjectRef::Channel(member.channel),
                    })?;
                if !seen.insert(member.channel) {
                    return Err(ModelError::AutomixChannel(member.channel));
                }
                let target = ParamRef::AutomixMember(member.channel, AutomixMemberParam::Weight);
                let (value, spec) = self.param(&target)?;
                spec.check(target, value)?;
            }
        }
        Ok(())
    }
}
