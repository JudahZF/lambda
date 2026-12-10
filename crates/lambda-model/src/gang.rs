//! Gangs: channels whose chosen controls move together (link groups).
//!
//! A gang is a show object with a stable ID, a name, a colour, its member
//! channels and the controls that it links ([`Link`]). A channel is in at
//! most one gang. Gangs are structure: `PutGang` and `RemoveGang` change
//! them, scenes never store them, and they need no new plan.
//!
//! The engine applies the link ([`Show::gang_sets`]): a parameter set of a
//! linked control of a member, from any client, MIDI, OSC or a control
//! surface, also sets that control of every other member, in the same
//! commit. A scene recall, its undo and the engine's own sets do not fan
//! out, and a set that fanned out does not fan out again, so there is no
//! loop, and clients replay the committed sets as they are.
//!
//! The rules:
//!
//! - Fader and send level move by the same change in dB ([`linked_level`]):
//!   each member keeps its offset, stops at the top of the range (and loses
//!   its offset there), and goes to Off under [`LINK_FLOOR_DB`]. A move to
//!   Off takes every member to Off; a move from Off moves only the members
//!   at Off, to the new level.
//! - Pan, trim and alignment delay move by the same change, and stop at
//!   each end of their range.
//! - Mute, polarity and send on copy the new state.
//! - Processing copies the new value of an FX parameter, an FX bypass or a
//!   plug-in value to the FX at the same insert position of each member
//!   that has the same kind there (for a plug-in, the same plug-in). A
//!   copy needs no known value on the member: a plug-in value that the
//!   show does not hold yet still gets the new value.
//! - A relative move needs the known values of both channels; a member
//!   whose value the show does not know gets none. A set that does not
//!   change its value moves no member.
//! - A send links to the member's send into the same bus; a member with no
//!   such send gets none. So a set that fans out names only the bus that
//!   the moved set names, and a client may make every set of the fan-out
//!   when it may make the moved one (`lambda_protocol::Access`).
//! - A suspended gang links nothing: the operator moves one member alone.
//! - A member that the same request sets itself keeps that value.

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::id::{ChannelId, FxId, GangId, ObjectRef, StripRef};
use crate::param::{ChannelParam, ParamRef, ParamSet, ParamValue, SendParam, range};
use crate::show::Show;
use crate::strip::Colour;

/// The most gangs in a show.
pub const MAX_GANGS: usize = 16;

/// A relative fader or send level move takes a member under this level
/// to Off, as the Down key does.
pub const LINK_FLOOR_DB: f32 = -80.0;

/// A control that a gang links. CDDL `link`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum Link {
    /// The channel fader, relative.
    #[n(0)]
    Fader,
    /// The channel mute.
    #[n(1)]
    Mute,
    /// The channel pan or balance, relative.
    #[n(2)]
    Pan,
    /// Each send's level (relative) and on.
    #[n(3)]
    Sends,
    /// The values of the inserts, position by position.
    #[n(4)]
    Processing,
    /// Trim and alignment delay (relative) and polarity.
    #[n(5)]
    Input,
}

impl Link {
    /// Every link, in code order.
    pub const ALL: [Self; 6] = [
        Self::Fader,
        Self::Mute,
        Self::Pan,
        Self::Sends,
        Self::Processing,
        Self::Input,
    ];
}

/// A set of links. CDDL `link-set`: bit `n` is the link with code `n`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LinkSet(u8);

impl LinkSet {
    /// No link.
    pub const EMPTY: Self = Self(0);
    /// Fader and mute: the links of a new gang.
    pub const FADER_MUTE: Self = Self::EMPTY.with(Link::Fader).with(Link::Mute);
    const ALL_BITS: u8 = 0b11_1111;

    /// The set with `link` added.
    #[must_use]
    pub const fn with(self, link: Link) -> Self {
        Self(self.0 | 1 << link as u8)
    }

    /// The set with `link` added, or taken out when it holds it.
    #[must_use]
    pub const fn toggled(self, link: Link) -> Self {
        Self(self.0 ^ 1 << link as u8)
    }

    /// True if the set holds `link`.
    pub const fn contains(self, link: Link) -> bool {
        self.0 & 1 << link as u8 != 0
    }
}

impl<C> Encode<C> for LinkSet {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u8(self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for LinkSet {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        let bits = d.u8()?;
        if bits & !Self::ALL_BITS == 0 {
            Ok(Self(bits))
        } else {
            Err(decode::Error::message("unknown link bit").at(position))
        }
    }
}

/// A gang. CDDL `gang`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Gang {
    /// Key 0: the ID.
    #[n(0)]
    pub id: GangId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the colour.
    #[n(2)]
    pub colour: Colour,
    /// Key 3: the member channels, each once, in operator order.
    #[n(3)]
    pub members: Vec<ChannelId>,
    /// Key 4: what the gang links.
    #[n(4)]
    pub links: LinkSet,
    /// Key 5: true while the gang links nothing. Left out of the document
    /// while false.
    #[cbor(n(5), default, skip_if = "std::ops::Not::not")]
    pub suspended: bool,
}

/// The level of a linked member at `level` when the moved control goes
/// from `old` to `new`: the rule of a relative fader or send level move
/// (module documentation).
pub fn linked_level(level: f32, old: f32, new: f32) -> f32 {
    if new == f32::NEG_INFINITY {
        return new;
    }
    if old == f32::NEG_INFINITY || level == f32::NEG_INFINITY {
        return if level == f32::NEG_INFINITY && old == f32::NEG_INFINITY {
            new
        } else {
            level
        };
    }
    let moved = level + (new - old);
    if moved < LINK_FLOOR_DB {
        f32::NEG_INFINITY
    } else {
        moved.min(*range::FADER_DB.end())
    }
}

/// How a relative link moves a member's number.
#[derive(Clone, Copy)]
enum Relative {
    /// A level in dB: [`linked_level`].
    Level,
    /// The same change, held in this range.
    Within(f32, f32),
}

impl Relative {
    /// The member's new value from `level`, when the moved control goes
    /// from `old` to `new`.
    fn apply(self, level: f32, old: f32, new: f32) -> f32 {
        match self {
            Self::Level => linked_level(level, old, new),
            Self::Within(low, high) => (level + new - old).clamp(low, high),
        }
    }
}

/// The relative rule of `target`, or `None` for a control that copies.
fn relative(target: &ParamRef) -> Option<Relative> {
    let within =
        |range: &std::ops::RangeInclusive<f32>| Relative::Within(*range.start(), *range.end());
    Some(match target {
        ParamRef::Channel(_, ChannelParam::Fader)
        | ParamRef::Send {
            param: SendParam::Level,
            ..
        } => Relative::Level,
        ParamRef::Channel(_, ChannelParam::Pan) => within(&range::PAN),
        ParamRef::Channel(_, ChannelParam::Trim) => within(&range::TRIM_DB),
        ParamRef::Channel(_, ChannelParam::Align) => within(&range::ALIGN_MS),
        _ => return None,
    })
}

impl Show {
    /// The gang with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn gang(&self, id: GangId) -> Result<&Gang, ModelError> {
        self.gangs
            .iter()
            .find(|gang| gang.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Gang(id)))
    }

    /// The gang that holds `channel`, if any.
    pub fn gang_of(&self, channel: ChannelId) -> Option<&Gang> {
        self.gangs
            .iter()
            .find(|gang| gang.members.contains(&channel))
    }

    /// The sets that the gangs add to `sets`: for each set of a linked
    /// control of a member of a gang that is not suspended, the set of
    /// that control of each other member, after the rules of the module
    /// documentation. Each member target comes once, from the first set
    /// that reaches it, and never when `sets` set it themselves. A value
    /// that is already current is left out. The added sets come after
    /// `sets`, so they apply in the same commit.
    pub fn gang_sets(&self, sets: &[ParamSet]) -> Vec<ParamSet> {
        let mut added: Vec<ParamSet> = Vec::new();
        for set in sets {
            let Some((channel, link)) = self.linked(&set.target) else {
                continue;
            };
            let Some(gang) = self
                .gang_of(channel)
                .filter(|gang| !gang.suspended && gang.links.contains(link))
            else {
                continue;
            };
            let old = match self.known_value(&set.target) {
                Some(ParamValue::Number(old)) => Some(old),
                _ => None,
            };
            self.fan(gang, channel, set, old, sets, &mut added);
        }
        added
    }

    /// Adds to `added` the set of each other member of `gang` that `set`
    /// of `channel` reaches. `old` is the moved number's value before it.
    fn fan(
        &self,
        gang: &Gang,
        channel: ChannelId,
        set: &ParamSet,
        old: Option<f32>,
        sets: &[ParamSet],
        added: &mut Vec<ParamSet>,
    ) {
        for member in gang.members.iter().filter(|member| **member != channel) {
            let Some(target) = self.member_target(&set.target, channel, *member) else {
                continue;
            };
            let taken = |list: &[ParamSet]| list.iter().any(|other| other.target == target);
            if taken(sets) || taken(added) {
                continue;
            }
            let current = self.known_value(&target);
            let value = match relative(&target) {
                None => set.value,
                Some(rule) => match (set.value, old, current) {
                    // A move of nothing moves no mate (a mate below the
                    // link floor would else go to Off).
                    (ParamValue::Number(new), Some(old), Some(ParamValue::Number(level)))
                        if new.to_bits() != old.to_bits() =>
                    {
                        ParamValue::Number(rule.apply(level, old, new))
                    }
                    // No move, or no known value to keep an offset from.
                    _ => continue,
                },
            };
            let linked = ParamSet {
                target,
                value,
                ramp: set.ramp,
            };
            if current != Some(value) && self.check_set(&linked).is_ok() {
                added.push(linked);
            }
        }
    }

    /// The same control of every other member of the gang that links
    /// `target` (a gang that is not suspended), whatever its value.
    pub fn gang_targets(&self, target: &ParamRef) -> Vec<ParamRef> {
        let Some((channel, link)) = self.linked(target) else {
            return Vec::new();
        };
        let gang = self.gang_of(channel);
        (gang.into_iter())
            .filter(|gang| !gang.suspended && gang.links.contains(link))
            .flat_map(|gang| gang.members.iter())
            .filter(|member| **member != channel)
            .filter_map(|member| self.member_target(target, channel, *member))
            .collect()
    }

    /// The channel and the link of a linked control, or `None` for a
    /// parameter that no gang links.
    fn linked(&self, target: &ParamRef) -> Option<(ChannelId, Link)> {
        Some(match *target {
            ParamRef::Channel(id, ChannelParam::Fader) => (id, Link::Fader),
            ParamRef::Channel(id, ChannelParam::Mute) => (id, Link::Mute),
            ParamRef::Channel(id, ChannelParam::Pan) => (id, Link::Pan),
            ParamRef::Channel(
                id,
                ChannelParam::Trim
                | ChannelParam::Align
                | ChannelParam::InvertLeft
                | ChannelParam::InvertRight,
            ) => (id, Link::Input),
            ParamRef::Send {
                from: StripRef::Channel(id),
                param: SendParam::Level | SendParam::On,
                ..
            } => (id, Link::Sends),
            ParamRef::Fx(fx, _) | ParamRef::FxBypass(fx) | ParamRef::Plugin(fx, _) => {
                match self.fx_owner(fx)? {
                    StripRef::Channel(id) => (id, Link::Processing),
                    StripRef::Bus(_) => return None,
                }
            }
            _ => return None,
        })
    }

    /// The control of `member` that matches `target` of `channel`, if the
    /// member has it.
    fn member_target(
        &self,
        target: &ParamRef,
        channel: ChannelId,
        member: ChannelId,
    ) -> Option<ParamRef> {
        Some(match *target {
            ParamRef::Channel(_, param) => ParamRef::Channel(member, param),
            ParamRef::Send { to, param, .. } => {
                let from = StripRef::Channel(member);
                self.strip(from)
                    .ok()?
                    .sends()
                    .iter()
                    .any(|send| send.bus == to)
                    .then_some(ParamRef::Send { from, to, param })?
            }
            ParamRef::Fx(fx, param) => ParamRef::Fx(self.same_fx(fx, channel, member)?, param),
            ParamRef::FxBypass(fx) => ParamRef::FxBypass(self.same_fx(fx, channel, member)?),
            ParamRef::Plugin(fx, param) => {
                ParamRef::Plugin(self.same_fx(fx, channel, member)?, param)
            }
            _ => return None,
        })
    }

    /// The FX of `member` at the insert position of `fx` in `channel`, if
    /// it has the same kind (for a plug-in, the same plug-in).
    fn same_fx(&self, fx: FxId, channel: ChannelId, member: ChannelId) -> Option<FxId> {
        let inserts = self.strip(StripRef::Channel(channel)).ok()?.inserts();
        let index = inserts.iter().position(|slot| *slot == Some(fx))?;
        let other = (*self
            .strip(StripRef::Channel(member))
            .ok()?
            .inserts()
            .get(index)?)?;
        let (mine, theirs) = (self.fx(fx).ok()?, self.fx(other).ok()?);
        let same_plugin = match (&mine.plugin, &theirs.plugin) {
            (Some(mine), Some(theirs)) => mine.plugin == theirs.plugin,
            (mine, theirs) => mine.is_none() && theirs.is_none(),
        };
        (mine.kind == theirs.kind && same_plugin).then_some(other)
    }

    /// Checks the gangs: their count, members that exist, and each channel
    /// in at most one gang, once.
    pub(crate) fn check_gangs(&self) -> Result<(), ModelError> {
        if self.gangs.len() > MAX_GANGS {
            return Err(ModelError::TooManyGangs(
                u32::try_from(self.gangs.len()).unwrap_or(u32::MAX),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for gang in &self.gangs {
            for member in &gang.members {
                self.channel(*member).map_err(|_| ModelError::Dangling {
                    from: ObjectRef::Gang(gang.id),
                    to: ObjectRef::Channel(*member),
                })?;
                if !seen.insert(*member) {
                    return Err(ModelError::GangMember(*member));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use lambda_catalogue::{SampleRate, Width};

    use super::*;
    use crate::fx::{FxInstance, PluginParamId, PluginRef};
    use crate::id::ShowId;
    use crate::show::ClockSource;
    use crate::strip::Channel;

    /// Finding K1: Processing copies a plug-in value to the member's same
    /// plug-in also while the show holds no value of it there: a copy needs
    /// no current value.
    #[test]
    fn processing_copies_a_plugin_value_that_the_member_does_not_hold() {
        let mut show = Show::new(
            ShowId::generate(),
            "Gang",
            SampleRate::Hz48000,
            ClockSource::Local("Test".into()),
        );
        let plugin = PluginRef {
            class_id: "565354416D7031746F6E650000000000".into(),
            name: "Comp".into(),
            ..PluginRef::default()
        };
        let mut fx = Vec::new();
        for name in ["Vox 1", "Vox 2"] {
            let mut channel = Channel::new(ChannelId::generate(), name, Width::Mono);
            let instance = FxInstance::plugin(FxId::generate(), Width::Mono, plugin.clone());
            channel.inserts[0] = Some(instance.id);
            fx.push(instance.id);
            show.fx.push(instance);
            show.channels.push(channel);
        }
        show.gangs.push(Gang {
            id: GangId::generate(),
            name: "Vox".into(),
            colour: Colour::default(),
            members: show.channels.iter().map(|ch| ch.id).collect(),
            links: LinkSet::EMPTY.with(Link::Processing),
            suspended: false,
        });
        let param = PluginParamId(7);
        let moved = ParamSet {
            target: ParamRef::Plugin(fx[0], param),
            value: ParamValue::Number(0.5),
            ramp: None,
        };
        assert_eq!(
            show.gang_sets(&[moved]),
            [ParamSet {
                target: ParamRef::Plugin(fx[1], param),
                ..moved
            }]
        );
    }

    /// Finding E1 (round 8): a set that does not change its fader moves no
    /// mate: a mate below the link floor stays where it is, not at Off.
    #[test]
    fn a_set_of_the_same_level_moves_no_mate() {
        let mut show = Show::new(
            ShowId::generate(),
            "Gang",
            SampleRate::Hz48000,
            ClockSource::Local("Test".into()),
        );
        for (name, db) in [("Kick", -90.0), ("Snare", -85.0)] {
            let mut channel = Channel::new(ChannelId::generate(), name, Width::Mono);
            channel.fader_db = db;
            show.channels.push(channel);
        }
        show.gangs.push(Gang {
            id: GangId::generate(),
            name: "Drums".into(),
            colour: Colour::default(),
            members: show.channels.iter().map(|ch| ch.id).collect(),
            links: LinkSet::FADER_MUTE,
            suspended: false,
        });
        let same = ParamSet {
            target: ParamRef::Channel(show.channels[0].id, ChannelParam::Fader),
            value: ParamValue::Number(-90.0),
            ramp: None,
        };
        assert_eq!(show.gang_sets(&[same]), []);
    }
}
