//! Virtual soundcheck: the mode in which channels play the recorded
//! sources on source B in place of the live inputs on source A.
//!
//! Start switches each channel that has a B patch and that the operator
//! did not mark to stay live to source B, and keeps the source of every
//! channel from just before. Return to live puts each kept source back,
//! so a channel that was on B before stays on B. While the mode is on, a
//! scene recall does not change source A or B, and a scene store keeps
//! the source from before the mode, so no recall brings a microphone back
//! to playback later, or playback over a microphone.

use minicbor::{Decode, Encode};

use crate::edit::Edit;
use crate::error::ModelError;
use crate::id::ChannelId;
use crate::param::{ChannelParam, ParamRef, ParamSet, ParamValue};
use crate::patch::InputPatch;
use crate::show::Show;
use crate::strip::{Channel, SourceSide, channel_count};

/// A B source that a soundcheck Start switches to: the channel's B patch
/// and the number of inputs from it that the channel takes (1 or 2).
pub type StartSource = (InputPatch, u16);

/// The virtual soundcheck of a show. CDDL `soundcheck`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Soundcheck {
    /// Key 0: the channels that stay live: Start leaves them on their
    /// source. Absent while empty.
    #[cbor(n(0), default, skip_if = "Vec::is_empty")]
    pub live: Vec<ChannelId>,
    /// Key 1: while the mode is on, the source of each channel just before
    /// it started, in channel order. Absent: the mode is off.
    #[n(1)]
    pub before: Option<Vec<KeptSource>>,
}

/// The source of one channel just before the mode started. CDDL
/// `kept-source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KeptSource {
    /// Key 0: the channel.
    #[n(0)]
    pub channel: ChannelId,
    /// Key 1: its source then.
    #[n(1)]
    pub source: SourceSide,
}

impl Soundcheck {
    /// True for the default: no channel stays live, and the mode is off.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// True while the mode is on.
    pub const fn is_on(&self) -> bool {
        self.before.is_some()
    }

    /// The source of `channel` just before the mode started, while it is
    /// on and the channel was there then.
    pub fn kept(&self, channel: ChannelId) -> Option<SourceSide> {
        (self.before.iter().flatten())
            .find(|kept| kept.channel == channel)
            .map(|kept| kept.source)
    }
}

/// The parameter set that puts `channel` on `source`.
fn source_set(channel: ChannelId, source: SourceSide) -> ParamSet {
    ParamSet {
        target: ParamRef::Channel(channel, ChannelParam::Source),
        value: ParamValue::Source(source),
        ramp: None,
    }
}

impl Show {
    /// The B patch of `channel`, if any.
    pub fn b_patch(&self, channel: ChannelId) -> Option<&InputPatch> {
        (self.patch.inputs.iter())
            .find(|input| input.channel == channel && input.side == SourceSide::B)
    }

    /// True if "all channels to `side`" switches `channel`: it has a patch
    /// on that side, and the operator did not mark it to stay live. A
    /// channel with no patch there keeps its live input.
    pub fn switches_to(&self, channel: &Channel, side: SourceSide) -> bool {
        (self.patch.inputs.iter()).any(|input| input.channel == channel.id && input.side == side)
            && !self.soundcheck.live.contains(&channel.id)
    }

    /// The sets of "all channels to `side`": one for each channel that it
    /// switches ([`Show::switches_to`]) and that is not on `side` yet. The
    /// one rule of every surface: the UI, a soft key, a scene action and a
    /// control surface. None while the virtual soundcheck is on: then only
    /// the operator's own switch of a channel and Return to live change a
    /// source.
    pub fn all_to(&self, side: SourceSide) -> Vec<ParamSet> {
        if self.soundcheck.is_on() {
            return Vec::new();
        }
        (self.channels.iter())
            .filter(|channel| self.switches_to(channel, side) && channel.source != side)
            .map(|channel| source_set(channel.id, side))
            .collect()
    }

    /// True if "all channels to `side`" is done: some channel switches to
    /// it ([`Show::switches_to`]), and every one of them is on `side`.
    pub fn all_on(&self, side: SourceSide) -> bool {
        let mut switched = (self.channels.iter())
            .filter(|channel| self.switches_to(channel, side))
            .peekable();
        switched.peek().is_some() && switched.all(|channel| channel.source == side)
    }

    /// The B patch of each channel that Start switches to B, in channel
    /// order, with the number of inputs it takes (1 or 2, from the
    /// channel's width): what the panel shows and a Start request names, so
    /// a B source that changed under the panel, also only in width, is seen.
    pub fn soundcheck_preview(&self) -> Vec<StartSource> {
        (self.channels.iter())
            .filter(|channel| self.switches_to(channel, SourceSide::B))
            .filter_map(|channel| {
                let patch = self.b_patch(channel.id).copied()?;
                Some((patch, channel_count(channel.width)))
            })
            .collect()
    }

    /// The change that starts the mode: the edit that keeps every
    /// channel's source, then the sets of "all channels to B"
    /// ([`Show::all_to`]). `None` while the mode is on.
    pub fn soundcheck_start(&self) -> Option<(Vec<Edit>, Vec<ParamSet>)> {
        if self.soundcheck.is_on() {
            return None;
        }
        let before = (self.channels.iter())
            .map(|channel| KeptSource {
                channel: channel.id,
                source: channel.source,
            })
            .collect();
        let sets = self.all_to(SourceSide::B);
        Some((vec![Edit::SetSoundcheck(Some(before))], sets))
    }

    /// The change that returns to live: the edit that ends the mode, then
    /// the sets that put each kept source back where it differs now. A
    /// channel added while the mode was on keeps its source. `None` while
    /// the mode is off.
    pub fn soundcheck_return(&self) -> Option<(Vec<Edit>, Vec<ParamSet>)> {
        let before = self.soundcheck.before.as_ref()?;
        let sets = (before.iter())
            .filter(|kept| {
                self.channel(kept.channel)
                    .is_ok_and(|channel| channel.source != kept.source)
            })
            .map(|kept| source_set(kept.channel, kept.source))
            .collect();
        Some((vec![Edit::SetSoundcheck(None)], sets))
    }

    /// Ends the mode in place, as Return to live does, with no change to
    /// commit: for a show that an engine starts with or loads. A show
    /// never starts on playback.
    pub fn end_soundcheck(&mut self) {
        for kept in self.soundcheck.before.take().into_iter().flatten() {
            if let Some(channel) = (self.channels.iter_mut()).find(|ch| ch.id == kept.channel) {
                channel.source = kept.source;
            }
        }
    }

    /// Every channel that the soundcheck names exists.
    pub(crate) fn check_soundcheck(&self) -> Result<(), ModelError> {
        let kept = (self.soundcheck.before.iter().flatten()).map(|kept| &kept.channel);
        for channel in self.soundcheck.live.iter().chain(kept) {
            self.channel(*channel)?;
        }
        Ok(())
    }

    /// The value that a scene stores for `target`: for a channel's source
    /// while the mode is on, the kept source; else `None`, and the scene
    /// stores the current value.
    pub(crate) fn soundcheck_value(&self, target: &ParamRef) -> Option<ParamValue> {
        match *target {
            ParamRef::Channel(channel, ChannelParam::Source) => {
                self.soundcheck.kept(channel).map(ParamValue::Source)
            }
            _ => None,
        }
    }

    /// True if a recall, its undo, a recall's delayed end or a scene action
    /// leaves `target` as it is because of the mode: a channel's source,
    /// while the mode is on.
    pub fn soundcheck_holds(&self, target: &ParamRef) -> bool {
        self.soundcheck.is_on() && matches!(target, ParamRef::Channel(_, ChannelParam::Source))
    }
}

#[cfg(test)]
mod tests {
    use lambda_catalogue::{SampleRate, Width};

    use super::*;
    use crate::control::MidiAction;
    use crate::id::{SceneId, ShowId};
    use crate::patch::IoChannel;
    use crate::scene::{RecallScope, Scene, SceneCounts};
    use crate::show::ClockSource;
    use crate::softkey::SoftKeyAction;

    /// Finding R7: "all channels to B" skipped a channel with no B patch
    /// in the UI, but the scene action and the surface key switched every
    /// channel to silence. [`Show::all_to`] is their one rule: it skips a
    /// channel with no patch on that side and one that stays live, and
    /// gives none during a virtual soundcheck, as no scene action does.
    #[test]
    fn all_channels_to_b_skips_no_patch_and_stay_live() {
        let mut show = Show::new(
            ShowId::generate(),
            "T",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let names = ["Kick", "Talk", "Host"];
        let ids = names.map(|name| {
            let channel = Channel::new(ChannelId::generate(), name, Width::Mono);
            let id = channel.id;
            show.channels.push(channel);
            id
        });
        for &channel in &ids[..2] {
            show.patch.inputs.push(InputPatch {
                channel,
                side: SourceSide::B,
                input: IoChannel(1),
            });
        }
        show.soundcheck.live.push(ids[1]);
        let kick = ParamRef::Channel(ids[0], ChannelParam::Source);
        let targets = |sets: Vec<ParamSet>| sets.iter().map(|set| set.target).collect::<Vec<_>>();
        assert_eq!(targets(show.all_to(SourceSide::B)), [kick]);
        let mut scene = Scene::new(
            SceneId::generate(),
            1,
            "",
            crate::Ramp::ZERO,
            RecallScope::default(),
            (crate::StateRef::default(), SceneCounts::default()),
        );
        scene.actions = vec![SoftKeyAction::AllSources(SourceSide::B)];
        assert_eq!(targets(show.scene_action_sets(&scene)), [kick]);
        show.soundcheck.before = Some(Vec::new());
        assert!(show.all_to(SourceSide::A).is_empty());
        scene.actions = vec![SoftKeyAction::Control(MidiAction::SetTo {
            target: kick,
            value: ParamValue::Source(SourceSide::B),
        })];
        assert!(show.scene_action_sets(&scene).is_empty());
    }
}
