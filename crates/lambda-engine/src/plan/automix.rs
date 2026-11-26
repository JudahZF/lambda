//! Automix groups in a plan (`spec/dsp/automix.md`, "Engine placement").
//!
//! A group's members are channels. They run in one task of their layer
//! ([`super::layout::Job::Automix`]): each member up to the automix point
//! (input, inserts) and its alignment pad, then its detector; the group's
//! pass; then each member's gain (before or after its pre-fader tap, by the
//! group's monitor switch) and the rest of its strip. So the gain of each
//! frame comes from the levels of that frame, for any worker count.

use std::collections::HashMap;

use lambda_dsp::SampleRate;
use lambda_dsp::automix::{Group, Member, Mode};
use lambda_model::{AutomixGroupId, AutomixMode, Show, StripRef};

use super::layout::StripPlan;
use super::state::Compensation;

/// One automix group of a layout, with at least one member.
#[derive(Debug)]
pub(super) struct AutomixPlan {
    pub(super) id: AutomixGroupId,
    /// The strip indices of the members, in member order.
    pub(super) members: Vec<usize>,
    /// The alignment pad of each member, in frames: the longest real
    /// insert latency of the members less the member's own.
    pub(super) pads: Vec<u32>,
    /// The mode.
    pub(super) mode: Mode,
    /// True if the gain comes before the pre-fader tap ("Automix the
    /// monitor sends too"); false, after it.
    pub(super) monitors: bool,
}

/// The automix groups of `show` that have a member in the plan, by show
/// order. Each member's strip gets its group and member index and its pad,
/// which adds to its latency, so compensation counts it. `index` maps strips
/// to strip indices. Call it right after the strip plans: the inserts set
/// the latency that the pads align.
pub(super) fn automix_plans(
    show: &Show,
    index: &HashMap<StripRef, usize>,
    strips: &mut [StripPlan],
) -> Vec<AutomixPlan> {
    let mut plans = Vec::new();
    for group in &show.automix {
        let members: Vec<usize> = (group.members.iter())
            .filter_map(|member| index.get(&StripRef::Channel(member.channel)).copied())
            .collect();
        let Some(longest) = members.iter().map(|&m| strips[m].latency).max() else {
            continue;
        };
        let pads: Vec<u32> = members
            .iter()
            .map(|&m| longest - strips[m].latency)
            .collect();
        for (k, (&m, &pad)) in members.iter().zip(&pads).enumerate() {
            let strip = &mut strips[m];
            strip.latency += pad;
            strip.aligned += pad;
            strip.automix = Some((plans.len(), k));
        }
        plans.push(AutomixPlan {
            id: group.id,
            members,
            pads,
            mode: match group.mode {
                AutomixMode::GainSharing => Mode::GainSharing,
                AutomixMode::Nom => Mode::Nom,
            },
            monitors: group.monitors,
        });
    }
    plans
}

/// The run state of one automix group. Its task owns it; the lead sets its
/// values between blocks.
#[derive(Debug)]
pub(super) struct GroupState {
    pub(super) group: Group,
    /// The member kernels, in member order.
    pub(super) kernels: Box<[Member]>,
    /// The members' pads and switches, in member order.
    pub(super) members: Box<[MemberState]>,
}

/// The alignment pad of one member and the switches that decide if it takes
/// part.
#[derive(Debug)]
pub(super) struct MemberState {
    /// One delay per channel. Empty with no pad.
    pub(super) pad: Box<[Compensation]>,
    on: bool,
    bypass: bool,
    muted: bool,
}

impl GroupState {
    /// The state of `plan`, settled at the values of `show`. With `fade` (a
    /// running engine), each member's participation rises from zero, so a
    /// new member fades in; a carried member takes its old state at
    /// install. Allocates.
    pub(super) fn new(
        rate: SampleRate,
        plan: &AutomixPlan,
        strips: &[StripPlan],
        show: &Show,
        fade: bool,
    ) -> Self {
        let group = show.automix_group(plan.id).ok();
        let on = group.is_some_and(|group| group.on);
        let mut kernel = Group::new(rate, plan.mode);
        if let Some(group) = group {
            kernel.set_threshold_db(group.threshold_db);
            kernel.set_nom_step_db(group.nom_step_db);
        }
        let mut kernels = Vec::with_capacity(plan.members.len());
        let mut members = Vec::with_capacity(plan.members.len());
        for (&strip, &pad) in plan.members.iter().zip(&plan.pads) {
            let member = match strips[strip].strip {
                StripRef::Channel(channel) => show.automix_of(channel).map(|(_, m)| *m),
                StripRef::Bus(_) => None,
            };
            let bypass = member.is_some_and(|member| member.bypass);
            let muted = show.acting_mute(strips[strip].strip);
            let active = on && !bypass && !muted;
            let weight = member.map_or(0.0, |member| member.weight_db);
            let mut state = Member::new(rate, weight, active && !fade);
            state.set_active(active);
            state.set_chair(member.is_some_and(|member| member.chair));
            kernels.push(state);
            members.push(MemberState {
                pad: if pad == 0 {
                    Box::default()
                } else {
                    (0..strips[strip].format.channels())
                        .map(|_| Compensation::new(rate, pad))
                        .collect()
                },
                on,
                bypass,
                muted,
            });
        }
        Self {
            group: kernel,
            kernels: kernels.into_boxed_slice(),
            members: members.into_boxed_slice(),
        }
    }

    /// Sets the group's on switch.
    pub(super) fn set_on(&mut self, on: bool) {
        for k in 0..self.members.len() {
            self.members[k].on = on;
            self.update(k);
        }
    }

    /// Sets the bypass of member `k`.
    pub(super) fn set_bypass(&mut self, k: usize, bypass: bool) {
        self.members[k].bypass = bypass;
        self.update(k);
    }

    /// Sets the acting mute of member `k`'s strip.
    pub(super) fn set_muted(&mut self, k: usize, muted: bool) {
        self.members[k].muted = muted;
        self.update(k);
    }

    /// Makes member `k` leave its group: its gain ramps to unity and it
    /// leaves the group's pass. The plan before a plan that drops it calls
    /// it.
    pub(super) fn leave(&mut self, k: usize) {
        self.members[k].on = false;
        self.update(k);
    }

    fn update(&mut self, k: usize) {
        let MemberState {
            on, bypass, muted, ..
        } = self.members[k];
        self.kernels[k].set_active(on && !bypass && !muted);
    }
}
