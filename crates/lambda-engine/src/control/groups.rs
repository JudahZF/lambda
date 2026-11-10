//! DCA groups and mute groups on the control side. A plan has no group: the
//! control thread folds each group value into the fader and mute targets of
//! the member strips, and the strips' own ramps smooth them
//! (`spec/dsp/base.md`, "DCA groups and mute groups"). So a membership edit
//! needs no new plan: it is a change of those targets.

use lambda_model::{
    BusParam, ChannelParam, ParamRef, ParamValue, Show, Strip, StripRef, combined_fader_db,
};

/// The fader (`true`) or mute (`false`) parameter of `strip`.
const fn gain_param(strip: StripRef, fader: bool) -> ParamRef {
    match (strip, fader) {
        (StripRef::Channel(id), true) => ParamRef::Channel(id, ChannelParam::Fader),
        (StripRef::Channel(id), false) => ParamRef::Channel(id, ChannelParam::Mute),
        (StripRef::Bus(id), true) => ParamRef::Bus(id, BusParam::Fader),
        (StripRef::Bus(id), false) => ParamRef::Bus(id, BusParam::Mute),
    }
}

/// The fader dB that acts on `strip` in `show`, from the current fader
/// values: `current` gives a running ramp's value, else the show's.
fn acting_fader(show: &Show, strip: StripRef, current: &impl Fn(&Show, &ParamRef) -> f32) -> f32 {
    combined_fader_db(
        current(show, &gain_param(strip, true)),
        show.dcas_of(strip)
            .map(|dca| current(show, &ParamRef::DcaFader(dca.id))),
    )
}

/// The plan targets that carry the value `value` of `target`. A strip
/// fader or mute becomes the acting value; a DCA fader, a DCA mute and a
/// mute group become the acting fader or mute of each member. Every other
/// target is its own. `show` holds the committed values; `current` gives
/// the value of a fader now (a running ramp's value, else the show's).
pub(super) fn dsp_targets(
    show: &Show,
    target: ParamRef,
    value: ParamValue,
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
            let muted = own || !show.muted_by(strip).is_empty();
            return vec![(target, ParamValue::Switch(muted))];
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
        _ => vec![(target, value)],
    }
}

/// The fader and mute targets of every strip of `after` whose acting value
/// differs from `before`: the result of a membership edit, or of a removed
/// group.
pub(super) fn changed_gains(
    before: &Show,
    after: &Show,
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
    }
    changes
}
