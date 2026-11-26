//! DCA groups and mute groups on the control side. A plan has no group: the
//! control thread folds each group value into the fader and mute targets of
//! the member strips, and the strips' own ramps smooth them
//! (`spec/dsp/base.md`, "DCA groups and mute groups"). So a membership edit
//! needs no new plan: it is a change of those targets.
//!
//! Dim on talkback folds the same way: a cue dim target is the acting
//! dim, the Dim switch or talkback on with its dim option on the cue bus of
//! the client that talks (`spec/dsp/generator.md`, "Dim on talkback").
//! Solo in place folds into the mute targets, and input priority into the
//! solo targets (`spec/dsp/base.md`, "Solo in place").

//!
//! A scene recall that changes membership glides ([`Glides`]): each strip
//! whose groups change moves from its acting fader just before the recall
//! to its new acting fader over the scene's ramp, so no member gain jumps.
//! A strip whose mute the recall must keep for the ramp
//! ([`Show::mute_holds`]) holds it there.

use std::time::{Duration, Instant};

use lambda_model::{
    BusParam, ChannelParam, CueId, CueParam, Mutes, ParamRef, ParamSet, ParamValue, Show, Strip,
    StripRef, TalkbackParam, combined_fader_db,
};
use lambda_protocol::GlideState;

use super::RAMP_STEP;
use super::ramp::blend;

/// One strip whose fader glides to a new membership, or whose mute holds,
/// for the ramp of a recall.
#[derive(Clone, Debug)]
struct Glide {
    strip: StripRef,
    /// The acting fader dB just before the change. `None`: the fader does
    /// not glide.
    from: Option<f32>,
    /// The mute that holds until the end. `None`: none holds.
    hold: Option<bool>,
    /// What muted the strip in the show when the hold started
    /// ([`Show::mutes`]), from the first commit after it: a commit that
    /// changes it ends the hold ([`Glides::end_changed`]).
    basis: Option<Mutes>,
    start: Instant,
    length: Duration,
    sent: Instant,
}

/// The strips that glide or hold. At most one glide per strip.
#[derive(Clone, Debug, Default)]
pub(super) struct Glides(Vec<Glide>);

impl Glides {
    /// Starts the glide of `strip` from the acting fader `from` with the
    /// mute `hold`, over `length`. It replaces a glide of the strip.
    pub(super) fn start(
        &mut self,
        strip: StripRef,
        from: Option<f32>,
        hold: Option<bool>,
        length: Duration,
        now: Instant,
    ) {
        self.cancel(strip);
        if from.is_some() || hold.is_some() {
            self.0.push(Glide {
                strip,
                from,
                hold,
                basis: None,
                start: now,
                length,
                sent: now,
            });
        }
    }

    /// Ends the glide of `strip`, if any.
    pub(super) fn cancel(&mut self, strip: StripRef) {
        self.0.retain(|glide| glide.strip != strip);
    }

    /// Ends every mute hold. Returns the strips that held.
    pub(super) fn release(&mut self) -> Vec<StripRef> {
        let released = (self.0.iter_mut())
            .filter_map(|glide| glide.hold.take().map(|_| glide.strip))
            .collect();
        self.0.retain(|glide| glide.from.is_some());
        released
    }

    /// The one rule that ends a hold, after each commit on every engine:
    /// a hold ends when the committed change altered what mutes its strip
    /// in `show` ([`Show::mutes`]: its own mute, a muting group or DCA,
    /// solo in place), whatever sent the change. A hold that has no basis
    /// yet (it started with this commit, or came from the engine in
    /// control) takes the show's. Returns the strips whose hold ended.
    pub(super) fn end_changed(&mut self, show: &Show) -> Vec<StripRef> {
        let mut ended = Vec::new();
        for glide in self.0.iter_mut().filter(|glide| glide.hold.is_some()) {
            let mutes = show.mutes(glide.strip);
            match &glide.basis {
                Some(basis) if *basis != mutes => {
                    glide.hold = None;
                    ended.push(glide.strip);
                }
                Some(_) => {}
                None => glide.basis = Some(mutes),
            }
        }
        self.0
            .retain(|glide| glide.from.is_some() || glide.hold.is_some());
        ended
    }

    /// The operator's hand wins over a glide: `sets` (a client's committed
    /// sets, after gang fan-out) end the fader glide of each strip whose
    /// fader they set, or the fader of a DCA that holds it in `show`. A
    /// mute hold stays. Returns the strips whose glide ended.
    pub(super) fn end_faders(&mut self, show: &Show, sets: &[ParamSet]) -> Vec<StripRef> {
        self.end_strips(&leveled(show, sets))
    }

    /// Ends the fader glide of each strip in `strips`. Returns the strips
    /// whose glide ended.
    pub(super) fn end_strips(&mut self, strips: &[StripRef]) -> Vec<StripRef> {
        let mut ended = Vec::new();
        for glide in &mut self.0 {
            if strips.contains(&glide.strip) && glide.from.take().is_some() {
                ended.push(glide.strip);
            }
        }
        self.0
            .retain(|glide| glide.from.is_some() || glide.hold.is_some());
        ended
    }

    /// Each strip whose fader glides.
    pub(super) fn faders(&self) -> impl Iterator<Item = StripRef> + '_ {
        (self.0.iter())
            .filter(|glide| glide.from.is_some())
            .map(|glide| glide.strip)
    }

    /// Each gliding or holding strip.
    pub(super) fn strips(&self) -> impl Iterator<Item = StripRef> + '_ {
        self.0.iter().map(|glide| glide.strip)
    }

    /// Each gliding or holding strip, with its hold.
    pub(super) fn holds(&self) -> Vec<(StripRef, Option<bool>)> {
        self.0
            .iter()
            .map(|glide| (glide.strip, glide.hold))
            .collect()
    }

    /// The glides as they are at `now`, for an engine that follows.
    pub(super) fn state(&self, now: Instant) -> Vec<GlideState> {
        (self.0.iter())
            .map(|glide| GlideState {
                strip: glide.strip,
                from_db: glide.from,
                hold: glide.hold,
                elapsed_ms: millis(now.saturating_duration_since(glide.start)),
                length_ms: millis(glide.length),
            })
            .collect()
    }

    /// The glides of `state`, which the engine in control made at `at`, in
    /// place of these. Each hold takes its basis from the show after the
    /// commit that the state came with ([`Glides::end_changed`]): the
    /// engine in control made the state after its holds' rule ran at that
    /// commit, so its holds match that show too.
    pub(super) fn take(&mut self, state: &[GlideState], at: Instant) {
        self.0 = (state.iter())
            .map(|glide| {
                let elapsed = Duration::from_millis(u64::from(glide.elapsed_ms));
                Glide {
                    strip: glide.strip,
                    from: glide.from_db,
                    hold: glide.hold,
                    basis: None,
                    start: at.checked_sub(elapsed).unwrap_or(at),
                    length: Duration::from_millis(u64::from(glide.length_ms)),
                    sent: at,
                }
            })
            .collect();
    }

    /// The plan value of the fader or mute target `target` of a gliding
    /// strip whose acting value is `value`: the fader between the old and
    /// the new acting value, and the mute that holds. Every other value is
    /// its own.
    pub(super) fn apply(&self, target: &ParamRef, value: ParamValue, now: Instant) -> ParamValue {
        let strip = match *target {
            ParamRef::Channel(id, ChannelParam::Fader | ChannelParam::Mute) => {
                StripRef::Channel(id)
            }
            ParamRef::Bus(id, BusParam::Fader | BusParam::Mute) => StripRef::Bus(id),
            _ => return value,
        };
        let Some(glide) = self.0.iter().find(|glide| glide.strip == strip) else {
            return value;
        };
        match (value, glide.from) {
            (ParamValue::Number(to), Some(from)) => {
                let elapsed = now.saturating_duration_since(glide.start);
                let fraction = (elapsed.as_secs_f64() / glide.length.as_secs_f64()).min(1.0);
                ParamValue::Number(blend(from, to, fraction))
            }
            (ParamValue::Switch(on), _) => ParamValue::Switch(glide.hold.unwrap_or(on)),
            (other, _) => other,
        }
    }

    /// About every [`RAMP_STEP`], the strips whose fader needs a new plan
    /// value, each with true when its glide ended now. A strip that only
    /// holds its mute comes once, when it ends. An ended glide is gone
    /// before the caller sends its last values.
    pub(super) fn step(&mut self, now: Instant) -> Vec<(StripRef, bool)> {
        let mut due = Vec::new();
        self.0.retain_mut(|glide| {
            let finished = now.saturating_duration_since(glide.start) >= glide.length;
            let fader =
                glide.from.is_some() && now.saturating_duration_since(glide.sent) >= RAMP_STEP;
            if finished || fader {
                glide.sent = now;
                due.push((glide.strip, finished));
            }
            !finished
        });
        due
    }
}

/// The strips whose level `sets` set: a strip's own fader, or the fader of
/// a DCA that holds it in `show`.
pub(super) fn leveled(show: &Show, sets: &[ParamSet]) -> Vec<StripRef> {
    let mut strips = Vec::new();
    for set in sets {
        match set.target {
            ParamRef::Channel(id, ChannelParam::Fader) => strips.push(StripRef::Channel(id)),
            ParamRef::Bus(id, BusParam::Fader) => strips.push(StripRef::Bus(id)),
            ParamRef::DcaFader(id) => {
                strips.extend(show.dca(id).iter().flat_map(|dca| dca.members.iter()));
            }
            _ => {}
        }
    }
    strips
}

/// `time` in whole milliseconds, at most `u32::MAX`.
pub(super) fn millis(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

/// The cue dim target of `show`: its acting dim.
fn dim_target(show: &Show, cue: CueId, talker: CueId) -> (ParamRef, ParamValue) {
    (
        ParamRef::cue_param(cue, CueParam::Dim),
        ParamValue::Switch(show.acting_dim(cue, talker)),
    )
}

/// The fader (`true`) or mute (`false`) parameter of `strip`.
pub(super) const fn gain_param(strip: StripRef, fader: bool) -> ParamRef {
    match (strip, fader) {
        (StripRef::Channel(id), true) => ParamRef::Channel(id, ChannelParam::Fader),
        (StripRef::Channel(id), false) => ParamRef::Channel(id, ChannelParam::Mute),
        (StripRef::Bus(id), true) => ParamRef::Bus(id, BusParam::Fader),
        (StripRef::Bus(id), false) => ParamRef::Bus(id, BusParam::Mute),
    }
}

/// The fader dB that acts on `strip` in `show`, from the current fader
/// values: `current` gives a running ramp's value, else the show's.
pub(super) fn acting_fader(
    show: &Show,
    strip: StripRef,
    current: &impl Fn(&Show, &ParamRef) -> f32,
) -> f32 {
    combined_fader_db(
        current(show, &gain_param(strip, true)),
        show.dcas_of(strip)
            .map(|dca| current(show, &ParamRef::DcaFader(dca.id))),
    )
}

/// The plan targets that carry the value `value` of `target`. A strip
/// fader or mute becomes the acting value; a DCA fader, a DCA mute and a
/// mute group become the acting fader or mute of each member; the cue dim
/// becomes the acting dim, and talkback on also sets it. Every other
/// target is its own. `show` holds the committed values; `current` gives
/// the value of a fader now (a running ramp's value, else the show's).
pub(super) fn dsp_targets(
    show: &Show,
    target: ParamRef,
    value: ParamValue,
    talker: CueId,
    current: impl Fn(&Show, &ParamRef) -> f32,
) -> Vec<(ParamRef, ParamValue)> {
    let strip = match target {
        ParamRef::Channel(id, ChannelParam::Fader | ChannelParam::Mute) => {
            Some(StripRef::Channel(id))
        }
        ParamRef::Bus(id, BusParam::Fader | BusParam::Mute) => Some(StripRef::Bus(id)),
        _ => None,
    };
    match (strip, value) {
        (Some(strip), ParamValue::Number(own)) => {
            let dcas = show
                .dcas_of(strip)
                .map(|dca| current(show, &ParamRef::DcaFader(dca.id)));
            return vec![(target, ParamValue::Number(combined_fader_db(own, dcas)))];
        }
        (Some(strip), ParamValue::Switch(own)) => {
            let mutes = lambda_model::Mutes {
                own,
                ..show.mutes(strip)
            };
            return vec![(target, ParamValue::Switch(mutes.any()))];
        }
        _ => {}
    }
    let mutes = |members: &[StripRef]| {
        members
            .iter()
            .map(|strip| {
                let muted = show.acting_mute(*strip);
                (gain_param(*strip, false), ParamValue::Switch(muted))
            })
            .collect()
    };
    match (target, value) {
        (ParamRef::DcaFader(id), ParamValue::Number(db)) => {
            let Ok(dca) = show.dca(id) else {
                return Vec::new();
            };
            let current = |show: &Show, param: &ParamRef| match param {
                ParamRef::DcaFader(other) if *other == id => db,
                _ => current(show, param),
            };
            dca.members
                .iter()
                .map(|strip| {
                    let acting = acting_fader(show, *strip, &current);
                    (gain_param(*strip, true), ParamValue::Number(acting))
                })
                .collect()
        }
        (ParamRef::DcaMute(id), _) => show
            .dca(id)
            .map_or_else(|_| Vec::new(), |dca| mutes(&dca.members)),
        (ParamRef::MuteGroup(id), _) => show
            .mute_group(id)
            .map_or_else(|_| Vec::new(), |group| mutes(&group.members)),
        (ParamRef::Cue(CueParam::Dim), _) => vec![dim_target(show, CueId::A, talker)],
        (ParamRef::CueB(CueParam::Dim), _) => vec![dim_target(show, CueId::B, talker)],
        (ParamRef::Talkback(TalkbackParam::On), _) => {
            let dims = CueId::ALL.map(|cue| dim_target(show, cue, talker));
            std::iter::once((target, value)).chain(dims).collect()
        }
        (ParamRef::Solo(strip) | ParamRef::SoloB(strip), _) => {
            let cue = target.cue().unwrap_or_default();
            vec![(target, ParamValue::Solo(show.acting_solo(cue, strip)))]
        }
        _ => vec![(target, value)],
    }
}

/// The fader and mute targets of every strip of `after` whose acting value
/// differs from `before` (also by solo in place), the solos whose acting
/// value differs (input priority), and each cue dim whose acting dim
/// differs: the result of a membership edit, a removed group, a solo or
/// cue switch, or a change of dim on talkback. `talker` is the cue bus of
/// the client that holds talkback on.
pub(super) fn changed_gains(
    before: &Show,
    after: &Show,
    talker: CueId,
    current: impl Fn(&Show, &ParamRef) -> f32,
) -> Vec<(ParamRef, ParamValue)> {
    let mut changes = Vec::new();
    for strip in after.strips().map(Strip::strip_ref) {
        let fader = acting_fader(after, strip, &current);
        if fader.to_bits() != acting_fader(before, strip, &current).to_bits() {
            changes.push((gain_param(strip, true), ParamValue::Number(fader)));
        }
        let muted = after.acting_mute(strip);
        if muted != before.acting_mute(strip) {
            changes.push((gain_param(strip, false), ParamValue::Switch(muted)));
        }
        for cue in CueId::ALL {
            let solo = after.acting_solo(cue, strip);
            if solo != before.acting_solo(cue, strip) {
                changes.push((ParamRef::solo(cue, strip), ParamValue::Solo(solo)));
            }
        }
    }
    for cue in CueId::ALL {
        if after.acting_dim(cue, talker) != before.acting_dim(cue, talker) {
            changes.push(dim_target(after, cue, talker));
        }
    }
    changes
}
