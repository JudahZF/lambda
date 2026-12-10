//! The two cue buses (Cue A and Cue B), solo, solo in place and the solo
//! rules that the engine applies.
//!
//! Each cue bus has its own output patch, monitor values and solo state per
//! strip, so two operators (front of house and monitors) solo without a
//! conflict. A client chooses the cue bus that its solo buttons act on; the
//! engine knows the choice from the client's subscription. Solo, the cue
//! monitor values and the solo in place switch are parameters that scenes
//! never store.
//!
//! Solo in place (SIP) is a switch of a cue bus that the operator arms. While
//! it is armed and a channel is soloed on that bus, every other channel that
//! is not solo-safe is muted. The mute folds into the channel's acting mute,
//! as a mute group does, so the channel's own mute does not change and a
//! recall during SIP leaves the right mutes when SIP ends. A bus solo is a
//! normal cue solo also while SIP is armed, and SIP never mutes a bus (FX
//! returns are buses, so they are always safe).
//!
//! One cue bus at a time holds solo in place: the main mix has one
//! audience, so one operator decides what it hears. Arming it on the other
//! cue bus is refused ([`ModelError::SoloInPlaceHeld`]) until it is
//! disarmed; solos on the other cue bus stay cue solos and do not mute.

use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::groups::SoloMode;
use crate::id::{BusId, StripRef};
use crate::param::{CueParam, ParamRef, ParamSet, ParamValue};
use crate::patch::IoChannel;
use crate::show::Show;
use crate::strip::{Solo, Strip};

/// One of the two cue buses. CDDL `cue-id`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(index_only)]
pub enum CueId {
    /// Cue A: the cue bus of every show before Cue B, and of a client that
    /// chooses none.
    #[default]
    #[n(0)]
    A,
    /// Cue B.
    #[n(1)]
    B,
}

impl CueId {
    /// Both cue buses, A first.
    pub const ALL: [Self; 2] = [Self::A, Self::B];

    /// The operator name: "Cue A" or "Cue B".
    pub const fn name(self) -> &'static str {
        match self {
            Self::A => "Cue A",
            Self::B => "Cue B",
        }
    }

    /// True for Cue A, the default of a message key.
    pub const fn is_a(&self) -> bool {
        matches!(self, Self::A)
    }

    /// The index, 0 for A and 1 for B.
    pub const fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }
}

/// True if an enum field `cue` is Cue A: with `skip_if`, a variant that
/// names Cue A encodes as it did before Cue B. A variant binds its fields
/// by reference, so the predicate takes one more.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::ref_option_ref,
    reason = "a minicbor `skip_if` predicate on an enum field takes `&&T`"
)]
pub(crate) fn is_cue_a(cue: &&CueId) -> bool {
    crate::cbor::is_default(*cue)
}

/// What a cue bus carries when no strip is soloed. CDDL `cue-source`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum CueSource {
    /// Silence.
    #[default]
    #[n(0)]
    Silent,
    /// A bus, for example main.
    #[n(1)]
    Bus(#[n(0)] BusId),
}

/// A stereo cue bus and its monitor controls. Every show has Cue A (key 8)
/// and Cue B (key 25). Soloed strips feed it at their PFL or AFL tap (the
/// solo state is on each strip). The patch sends it to outputs. Keys 2 to
/// 12 are absent in the document at their defaults. CDDL `cue-bus`.
///
/// The PFL trim acts on each PFL source as it enters the bus; then the
/// external input joins, then mono, the level, dim and the output delay act
/// on the bus, in that order (`spec/dsp/base.md`).
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent key of the show document"
)]
pub struct CueBus {
    /// Key 0: the source when no strip is soloed.
    #[n(0)]
    pub idle: CueSource,
    /// Key 1: the level in dB (see [`crate::range::CUE_DB`]).
    #[cbor(n(1), with = "crate::cbor::float")]
    pub level_db: f32,
    /// Key 2: how a new solo acts on the other solos of this bus. Not in
    /// scenes.
    #[cbor(n(2), skip_if = "crate::cbor::is_default")]
    pub solo_mode: SoloMode,
    /// Key 3: true while the cue bus is dimmed by [`CueBus::dim_db`].
    #[cbor(n(3), skip_if = "crate::cbor::is_default")]
    pub dim: bool,
    /// Key 4: the dim level in dB (see [`crate::range::DIM_DB`]).
    #[cbor(n(4), with = "crate::cbor::dim_db", has_nil)]
    pub dim_db: f32,
    /// Key 5: true if both sides carry the mean of the two sides.
    #[cbor(n(5), skip_if = "crate::cbor::is_default")]
    pub mono: bool,
    /// Key 6: the gain in dB of each PFL source against the AFL sources
    /// (see [`crate::range::PFL_TRIM_DB`]).
    #[cbor(n(6), with = "crate::cbor::float", skip_if = "crate::cbor::is_default")]
    pub pfl_trim_db: f32,
    /// Key 7: the delay of the bus output in ms (see
    /// [`crate::range::CUE_DELAY_MS`]): the operator's offset that aligns
    /// headphones or a wedge with the PA at the mix position.
    #[cbor(n(7), with = "crate::cbor::float", skip_if = "crate::cbor::is_default")]
    pub delay_ms: f32,
    /// Key 8: the first of the two backend inputs of the external input
    /// (a second console's cue, a comms feed or a reference player), or
    /// none. Not a show channel.
    #[n(8)]
    pub external: Option<IoChannel>,
    /// Key 9: the level of the external input in dB (see
    /// [`crate::range::CUE_DB`]).
    #[cbor(n(9), with = "crate::cbor::float", skip_if = "crate::cbor::is_default")]
    pub external_db: f32,
    /// Key 10: true while the external input plays into the bus.
    #[cbor(n(10), skip_if = "crate::cbor::is_default")]
    pub external_on: bool,
    /// Key 11: true while solo in place is armed: a channel solo on this
    /// bus mutes every other channel that is not solo-safe. The engine
    /// clears it at a load and a start.
    #[cbor(n(11), skip_if = "crate::cbor::is_default")]
    pub solo_in_place: bool,
    /// Key 12: true if an input solo overrides a bus solo: while a channel
    /// is soloed on this bus, the bus solos are held (off in the audio) and
    /// return when the last channel solo ends.
    #[cbor(n(12), skip_if = "crate::cbor::is_default")]
    pub input_priority: bool,
}

impl Default for CueBus {
    fn default() -> Self {
        Self {
            idle: CueSource::Silent,
            level_db: 0.0,
            solo_mode: SoloMode::Additive,
            dim: false,
            dim_db: crate::range::DIM_DEFAULT_DB,
            mono: false,
            pfl_trim_db: 0.0,
            delay_ms: 0.0,
            external: None,
            external_db: 0.0,
            external_on: false,
            solo_in_place: false,
            input_priority: false,
        }
    }
}

impl Show {
    /// The cue bus `cue`.
    pub const fn cue_bus(&self, cue: CueId) -> &CueBus {
        match cue {
            CueId::A => &self.cue,
            CueId::B => &self.cue_b,
        }
    }

    /// The cue bus `cue`, for change.
    pub(crate) const fn cue_bus_mut(&mut self, cue: CueId) -> &mut CueBus {
        match cue {
            CueId::A => &mut self.cue,
            CueId::B => &mut self.cue_b,
        }
    }

    /// The solo state of `strip` on `cue`; off for a strip that does not
    /// exist.
    pub fn solo(&self, cue: CueId, strip: StripRef) -> Solo {
        let solos = match strip {
            StripRef::Channel(id) => self.channel(id).map(|ch| [ch.solo, ch.solo_b]),
            StripRef::Bus(id) => self.bus(id).map(|bus| [bus.solo, bus.solo_b]),
        };
        solos.map_or(Solo::Off, |solos| solos[cue.index()])
    }

    /// True if a channel is soloed on `cue`.
    pub fn channel_soloed(&self, cue: CueId) -> bool {
        (self.channels.iter()).any(|ch| [ch.solo, ch.solo_b][cue.index()] != Solo::Off)
    }

    /// True while solo in place acts on `cue`: it is armed and a channel is
    /// soloed on it.
    pub fn solo_in_place(&self, cue: CueId) -> bool {
        self.cue_bus(cue).solo_in_place && self.channel_soloed(cue)
    }

    /// The cue bus that holds solo in place: the one where it is armed. At
    /// most one cue bus holds it ([`ModelError::SoloInPlaceHeld`]).
    pub fn sip_holder(&self) -> Option<CueId> {
        CueId::ALL
            .into_iter()
            .find(|cue| self.cue_bus(*cue).solo_in_place)
    }

    /// The cue bus whose solo in place mutes `strip`: a channel that is not
    /// solo-safe, while a channel is soloed on the cue bus that holds solo
    /// in place and this one is not. Only the solos of that cue bus count:
    /// a solo on the other cue bus neither mutes nor saves a channel.
    pub fn sip_mutes(&self, strip: StripRef) -> Option<CueId> {
        let StripRef::Channel(id) = strip else {
            return None;
        };
        let safe = self.channel(id).map_or(true, |channel| channel.solo_safe);
        let cue = self.sip_holder()?;
        (!safe && self.channel_soloed(cue) && self.solo(cue, strip) == Solo::Off).then_some(cue)
    }

    /// Checks that `sets`, as one batch, leave solo in place armed on one
    /// cue bus at most: the rule holds across two parameters, so it is
    /// checked on the state after the whole batch. A hand-over from one
    /// cue bus to the other in one batch passes; two arms fail.
    ///
    /// # Errors
    ///
    /// [`ModelError::SoloInPlaceHeld`] with the cue bus that holds it
    /// before the batch (Cue A when none does).
    pub(crate) fn check_sip_sets(&self, sets: &[ParamSet]) -> Result<(), ModelError> {
        let armed = |cue: CueId| {
            (sets.iter().rev())
                .find_map(|set| match (set.target, set.value) {
                    (ParamRef::Cue(CueParam::SoloInPlace), ParamValue::Switch(on))
                        if cue == CueId::A =>
                    {
                        Some(on)
                    }
                    (ParamRef::CueB(CueParam::SoloInPlace), ParamValue::Switch(on))
                        if cue == CueId::B =>
                    {
                        Some(on)
                    }
                    _ => None,
                })
                .unwrap_or(self.cue_bus(cue).solo_in_place)
        };
        if armed(CueId::A) && armed(CueId::B) {
            return Err(ModelError::SoloInPlaceHeld(
                self.sip_holder().unwrap_or(CueId::A),
            ));
        }
        Ok(())
    }

    /// True if input priority holds the solo of `strip` on `cue`: it is a
    /// soloed bus, the option is on and a channel is soloed on the bus.
    pub fn solo_held(&self, cue: CueId, strip: StripRef) -> bool {
        matches!(strip, StripRef::Bus(_))
            && self.cue_bus(cue).input_priority
            && self.solo(cue, strip) != Solo::Off
            && self.channel_soloed(cue)
    }

    /// The solo of `strip` that `cue` plays: off while input priority
    /// holds it ([`Show::solo_held`]), else its solo state.
    pub fn acting_solo(&self, cue: CueId, strip: StripRef) -> Solo {
        if self.solo_held(cue, strip) {
            Solo::Off
        } else {
            self.solo(cue, strip)
        }
    }

    /// The sets that the solo mode of each cue bus adds to `sets`: on a
    /// bus in exclusive mode, the last set that turns a solo on keeps its
    /// strip soloed and turns every other solo of that bus off. The extra
    /// sets come after `sets`, in cue bus and strip order, so they apply in
    /// the same commit; a strip that `sets` already turns off gets none.
    /// Empty in additive mode, and when no set turns a solo on.
    pub fn solo_rule(&self, sets: &[ParamSet]) -> Vec<ParamSet> {
        let mut rule = Vec::new();
        for cue in CueId::ALL {
            let solo_of = |set: &ParamSet| match (set.target.solo_strip(), set.value) {
                (Some((on, strip)), ParamValue::Solo(solo)) if on == cue => Some((strip, solo)),
                _ => None,
            };
            let kept = (sets.iter().rev().filter_map(solo_of))
                .find_map(|(strip, solo)| (solo != Solo::Off).then_some(strip));
            let (SoloMode::Exclusive, Some(kept)) = (self.cue_bus(cue).solo_mode, kept) else {
                continue;
            };
            let after = |strip: StripRef| {
                (sets.iter().rev().filter_map(solo_of))
                    .find_map(|(set, solo)| (set == strip).then_some(solo))
                    .unwrap_or_else(|| self.solo(cue, strip))
            };
            rule.extend(
                (self.strips())
                    .map(Strip::strip_ref)
                    .filter(|strip| *strip != kept && after(*strip) != Solo::Off)
                    .map(|strip| solo_off(cue, strip)),
            );
        }
        rule
    }

    /// The sets that turn every solo of `cue` off, in strip order. Empty
    /// when no strip is soloed on it.
    pub fn clear_solo(&self, cue: CueId) -> Vec<ParamSet> {
        (self.strips())
            .map(Strip::strip_ref)
            .filter(|strip| self.solo(cue, *strip) != Solo::Off)
            .map(|strip| solo_off(cue, strip))
            .collect()
    }

    /// Checks both cue buses: an idle bus, the parameter ranges, and solo
    /// in place on one cue bus at most.
    pub(crate) fn check_cues(&self) -> Result<(), ModelError> {
        if self.cue.solo_in_place && self.cue_b.solo_in_place {
            return Err(ModelError::SoloInPlaceHeld(CueId::A));
        }
        for cue in CueId::ALL {
            if let CueSource::Bus(id) = self.cue_bus(cue).idle {
                self.bus(id)?;
            }
            let params = [
                CueParam::DimLevel,
                CueParam::PflTrim,
                CueParam::Delay,
                CueParam::ExternalLevel,
            ];
            let targets = params.map(|param| ParamRef::cue_param(cue, param));
            for target in [ParamRef::cue_level(cue)].into_iter().chain(targets) {
                let (value, spec) = self.param(&target)?;
                spec.check(target, value)?;
            }
        }
        Ok(())
    }
}

/// The set that turns the solo of `strip` on `cue` off.
const fn solo_off(cue: CueId, strip: StripRef) -> ParamSet {
    ParamSet {
        target: ParamRef::solo(cue, strip),
        value: ParamValue::Solo(Solo::Off),
        ramp: None,
    }
}

#[cfg(test)]
mod tests {
    use lambda_catalogue::{SampleRate, Width};

    use super::*;
    use crate::id::{ChannelId, ShowId};
    use crate::show::ClockSource;
    use crate::strip::Channel;

    /// Spec ("Solo in place and input priority"): one cue bus at a time
    /// holds solo in place. With solos on both cue buses, only the solos of
    /// the holder count: a channel soloed on the other cue bus is muted,
    /// and the other cue bus cannot arm it.
    #[test]
    fn one_cue_bus_holds_solo_in_place_and_only_its_solos_count() {
        let mut show = Show::new(
            ShowId::generate(),
            "Two operators",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        for name in ["Kick", "Vox", "Keys"] {
            show.channels
                .push(Channel::new(ChannelId::generate(), name, Width::Mono));
        }
        let strip = |index: usize| StripRef::Channel(show.channels[index].id);
        let [kick, vox, keys] = [strip(0), strip(1), strip(2)];
        let arm = |cue| ParamSet {
            target: ParamRef::cue_param(cue, CueParam::SoloInPlace),
            value: ParamValue::Switch(true),
            ramp: None,
        };
        show.apply_sets(&[arm(CueId::A)]).expect("Cue A arms");
        show.channels[0].solo = Solo::Pfl;
        show.channels[1].solo_b = Solo::Pfl;
        assert_eq!(show.sip_mutes(kick), None, "soloed on the holder");
        assert_eq!(
            show.sip_mutes(vox),
            Some(CueId::A),
            "a Cue B solo does not save it"
        );
        assert_eq!(show.sip_mutes(keys), Some(CueId::A));
        assert_eq!(
            show.apply_sets(&[arm(CueId::B)]),
            Err(ModelError::SoloInPlaceHeld(CueId::A))
        );
        show.cue_b.solo_in_place = true;
        assert_eq!(show.validate(), Err(ModelError::SoloInPlaceHeld(CueId::A)));
    }

    /// Review finding R8: each set of a batch was checked against the
    /// show before it, so one batch could arm solo in place on both cue
    /// buses, and the show then failed its own validation. The batch is
    /// checked on its final state: two arms fail, a hand-over from Cue A
    /// to Cue B passes.
    #[test]
    fn a_batch_is_checked_on_its_final_solo_in_place_state() {
        let mut show = Show::new(
            ShowId::generate(),
            "Batch",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let sip = |cue, on| ParamSet {
            target: ParamRef::cue_param(cue, CueParam::SoloInPlace),
            value: ParamValue::Switch(on),
            ramp: None,
        };
        assert_eq!(
            show.apply_sets(&[sip(CueId::A, true), sip(CueId::B, true)]),
            Err(ModelError::SoloInPlaceHeld(CueId::A))
        );
        assert_eq!(show.sip_holder(), None, "nothing applied");
        show.apply_sets(&[sip(CueId::A, true)]).expect("Cue A arms");
        (show.apply_sets(&[sip(CueId::A, false), sip(CueId::B, true)]))
            .expect("a hand-over in one batch");
        assert_eq!(show.sip_holder(), Some(CueId::B));
        assert_eq!(show.validate(), Ok(()));
    }
}
