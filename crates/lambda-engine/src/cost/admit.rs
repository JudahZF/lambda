//! Admission: hard caps and the DSP budget.

use std::time::Duration;

use lambda_dsp::Width;
use lambda_model::{BusProfile, ClockSource, ObjectRef, OutputSource, Show, channel_count};
use lambda_protocol::{DspLoad, Limit, Reason};

use super::{BUS_PROFILES, CostModel, Policy, TaskCost, WorkerChoice};
use crate::plan::{BlockFrames, Layout, PlanConfig, RackPlan};
use crate::rack::{
    MAX_RACK_FRAMES, MAX_RACK_PLUGINS, MAX_RACKS, RackRules, RuntimeKind, hop_margin,
};

/// An admitted plan: its worker count and schedule bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admission {
    /// The worker count, with the lead: `1..=policy.pool`.
    pub workers: usize,
    /// The schedule bound at that worker count, in nanoseconds per block.
    pub bound_ns: u64,
    /// The budget, in nanoseconds per block.
    pub budget_ns: u64,
}

impl Admission {
    /// The protocol load, saturated to `u32`.
    pub fn load(&self) -> DspLoad {
        DspLoad {
            used_ns: u32::try_from(self.bound_ns).unwrap_or(u32::MAX),
            budget_ns: u32::try_from(self.budget_ns).unwrap_or(u32::MAX),
        }
    }
}

/// Checks hard caps and picks workers for the layered schedule. Control thread.
///
/// Every failing limit is reported, in this order: rate, AES67, I/O
/// channels, bus inputs, DSP budget. A stereo patch uses two
/// consecutive I/O channels. Sends count even while off. An AES67 show
/// needs `aes67`: true if the engine runs AES67.
///
/// Each layer with `w` workers costs the list-scheduling bound
/// `ceil((total + (w - 1) * largest) / w)`, that is
/// `total / w + (1 - 1 / w) * largest`, plus one barrier. Workers claim
/// tasks greedily, so no layer takes longer. [`WorkerChoice::Fewest`] picks the first count that fits. [`WorkerChoice::All`]
/// uses the pool size. An incompatible model (rate or block size) cannot admit
/// a plan. DSP-budget objects stay empty; control names added or touched objects.
///
/// # Errors
///
/// All failing limits. A DSP-budget reason gives the smallest schedule bound
/// and the budget, in nanoseconds.
pub fn admit(
    show: &Show,
    costs: &[Vec<TaskCost>],
    model: &CostModel,
    plan: &PlanConfig,
    policy: &Policy,
    aes67: bool,
) -> Result<Admission, Vec<Reason>> {
    let mut reasons = check_caps(show, *plan, BUS_PROFILES, aes67);
    let budget_ns = u64::try_from(plan.period().as_nanos() * u128::from(policy.budget.get()) / 100)
        .unwrap_or(u64::MAX);
    let layers = layer_costs(costs, model);
    let compatible = model.rate() == plan.rate && model.block() == plan.block;
    let pool = usize::from(policy.pool.get());
    let mut smallest = u64::MAX;
    let mut chosen = None;
    for workers in 1..=pool {
        let bound_ns = if compatible {
            bound(&layers, model, workers)
        } else {
            u64::MAX
        };
        smallest = smallest.min(bound_ns);
        if bound_ns <= budget_ns
            && chosen.is_none()
            && (policy.workers == WorkerChoice::Fewest || workers == pool)
        {
            chosen = Some(Admission {
                workers,
                bound_ns,
                budget_ns,
            });
        }
    }
    if chosen.is_none() {
        reasons.push(Reason {
            limit: Limit::DspBudget,
            needed: smallest,
            available: budget_ns,
            objects: Vec::new(),
        });
    }
    if reasons.is_empty() {
        // The absence of a budget reason means that a worker count was found.
        chosen.ok_or(reasons)
    } else {
        Err(reasons)
    }
}

/// The schedule bound of `(total, largest task)` layers at `workers`.
fn bound(layers: &[(u64, u64)], model: &CostModel, workers: usize) -> u64 {
    layer_bounds(layers, model, workers).fold(0, u64::saturating_add)
}

/// The schedule bound of each `(total, largest task)` layer at `workers`,
/// with its barrier.
fn layer_bounds<'a>(
    layers: &'a [(u64, u64)],
    model: &'a CostModel,
    workers: usize,
) -> impl Iterator<Item = u64> + 'a {
    let workers_u128 = u128::try_from(workers).unwrap_or(u128::MAX).max(1);
    layers.iter().map(move |&(total, largest)| {
        let work = u128::from(total) + (workers_u128 - 1) * u128::from(largest);
        u64::try_from(work.div_ceil(workers_u128))
            .unwrap_or(u64::MAX)
            .saturating_add(model.barrier_ns(workers))
    })
}

/// The `(total, largest task)` of each layer of `costs`.
fn layer_costs(costs: &[Vec<TaskCost>], model: &CostModel) -> Vec<(u64, u64)> {
    costs
        .iter()
        .map(|layer| {
            layer
                .iter()
                .map(|task| model.task_ns(task))
                .fold((0_u64, 0_u64), |(total, largest), task| {
                    (total.saturating_add(task), largest.max(task))
                })
        })
        .collect()
}

/// [`admit`] for `layout`, then its plug-in racks against `rules` (see
/// [`crate::rack`]). Without `rules` the engine runs no racks, and the
/// layout has none. Control thread.
///
/// Rack reasons follow the others, in this order: block size, rack count,
/// plug-ins per rack, platform qualification, worker window, worker
/// processes, VM ports, plug-in cores. A rack's window is one block period
/// less the schedule bound up to the end of its layer, at the admitted
/// worker count; it is checked only when the DSP budget fits. Admission
/// stores it in the rack's plan ([`RackPlan::window`]): the lane's read
/// deadline uses the same value.
///
/// Each check uses the rack's runtime ([`RackPlan::runtime`]):
///
/// - Linux: a mixed rack (more than one platform) needs each of its
///   platforms and [`RackRules::mixed`] at the block size; the mixed floor
///   replaces the per-platform floors. Its segments count against
///   [`RackRules::max_workers`], and it needs a plug-in core.
/// - VM: [`RackRules::vm`] at the block size, and a window for one
///   segment. The VM racks count against the live VM ports
///   ([`Layout::ask_runtimes`]), not against the workers or the cores.
/// - None: only the block size, rack count and plug-ins per rack, which
///   are the same for every runtime. The rack gets no lane.
///
/// # Errors
///
/// All failing limits.
pub(crate) fn admit_layout(
    show: &Show,
    layout: &mut Layout,
    model: &CostModel,
    policy: Policy,
    aes67: bool,
    rules: Option<&RackRules>,
) -> Result<Admission, Vec<Reason>> {
    let plan = layout.config();
    let admitted = admit(show, layout.costs(), model, plan, &policy, aes67);
    let Some(rules) = rules.filter(|_| !layout.racks.is_empty()) else {
        return admitted;
    };
    let workers = admitted.as_ref().ok().map(|admission| admission.workers);
    let rack_reasons = check_racks(layout, model, workers, rules);
    match admitted {
        Ok(admission) if rack_reasons.is_empty() => Ok(admission),
        Ok(_) => Err(rack_reasons),
        Err(mut reasons) => {
            reasons.extend(rack_reasons);
            Err(reasons)
        }
    }
}

fn check_racks(
    layout: &mut Layout,
    model: &CostModel,
    workers: Option<usize>,
    rules: &RackRules,
) -> Vec<Reason> {
    let plan = *layout.config();
    let linux = |rack: &&RackPlan| rack.runtime.kind == RuntimeKind::Linux;
    let vm = |rack: &&RackPlan| rack.runtime.kind == RuntimeKind::Vm;
    let all = objects(&layout.racks);
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let mut reasons = Vec::new();
    if plan.block.get() > MAX_RACK_FRAMES {
        reasons.push(Reason {
            limit: Limit::RackBlock,
            needed: u64::from(plan.block.get()),
            available: u64::from(MAX_RACK_FRAMES),
            objects: all,
        });
    }
    if layout.racks.len() > MAX_RACKS {
        reasons.push(Reason {
            limit: Limit::Racks,
            needed: count(layout.racks.len()),
            available: count(MAX_RACKS),
            objects: objects(&layout.racks[MAX_RACKS..]),
        });
    }
    for rack in layout
        .racks
        .iter()
        .filter(|rack| rack.ids.len() > MAX_RACK_PLUGINS)
    {
        reasons.push(Reason {
            limit: Limit::RackPlugins,
            needed: count(rack.ids.len()),
            available: count(MAX_RACK_PLUGINS),
            objects: objects([rack]),
        });
    }
    check_windows(layout, model, workers, rules, &mut reasons);
    let segments: usize = (layout.racks.iter().filter(linux))
        .map(RackPlan::segments)
        .sum();
    if segments > usize::from(rules.max_workers) {
        reasons.push(Reason {
            limit: Limit::PluginWorkers,
            needed: count(segments),
            available: u64::from(rules.max_workers),
            objects: objects(layout.racks.iter().filter(linux)),
        });
    }
    let vm_racks = layout.racks.iter().filter(vm).count();
    if vm_racks > layout.vm_ports {
        reasons.push(Reason {
            limit: Limit::VmPorts,
            needed: count(vm_racks),
            available: count(layout.vm_ports),
            objects: objects(layout.racks.iter().filter(vm)),
        });
    }
    if !rules.worker_cores && layout.racks.iter().any(|rack| linux(&rack)) {
        reasons.push(Reason {
            limit: Limit::PluginCores,
            needed: 1,
            available: 0,
            objects: objects(layout.racks.iter().filter(linux)),
        });
    }
    reasons
}

/// The platform and window checks of each rack with a runtime. Stores
/// each rack's window ([`RackPlan::window`]) when the DSP budget fits
/// (`workers` is some).
fn check_windows(
    layout: &mut Layout,
    model: &CostModel,
    workers: Option<usize>,
    rules: &RackRules,
    reasons: &mut Vec<Reason>,
) {
    let plan = *layout.config();
    let period = plan.period();
    let hop = hop_margin(period);
    let ends: Vec<u64> = workers.map_or_else(Vec::new, |workers| {
        let layers = layer_costs(layout.costs(), model);
        layer_bounds(&layers, model, workers)
            .scan(0_u64, |end, bound| {
                *end = end.saturating_add(bound);
                Some(*end)
            })
            .collect()
    });
    for rack in &mut layout.racks {
        let floor = match rack.runtime.kind {
            RuntimeKind::Linux => rack_floor(rack, rules, plan.block),
            RuntimeKind::Vm => rules.vm_floor(plan.block),
            RuntimeKind::None(_) => continue,
        };
        let Some(floor) = floor else {
            reasons.push(Reason {
                limit: Limit::PluginPlatform,
                needed: u64::from(plan.block.get()),
                available: 0,
                objects: objects([&*rack]),
            });
            continue;
        };
        let Some(&end) = ends.get(rack.layer) else {
            continue;
        };
        let hops = u32::try_from(rack.segments() - 1).unwrap_or(u32::MAX);
        let needed = u64::try_from((hop * hops + floor).as_nanos()).unwrap_or(u64::MAX);
        let window = u64::try_from(period.as_nanos())
            .unwrap_or(u64::MAX)
            .saturating_sub(end);
        rack.window = Duration::from_nanos(window);
        if window < needed {
            reasons.push(Reason {
                limit: Limit::RackWindow,
                needed,
                available: window,
                objects: objects([&*rack]),
            });
        }
    }
}

/// The plug-ins of `racks`, as reason objects.
fn objects<'a>(racks: impl IntoIterator<Item = &'a RackPlan>) -> Vec<ObjectRef> {
    (racks.into_iter())
        .flat_map(|rack| rack.ids.iter().map(|id| ObjectRef::Fx(*id)))
        .collect()
}

/// The window floor of `rack` at `block`: the largest floor of its
/// platforms, or the mixed floor for a mixed rack. `None` if a platform, or
/// mixed racks, are not qualified there.
fn rack_floor(rack: &RackPlan, rules: &RackRules, block: BlockFrames) -> Option<Duration> {
    let floors: Option<Vec<_>> = (rack.platforms.iter())
        .map(|platform| rules.floor(*platform, block))
        .collect();
    let floors = floors?;
    if rack.segments() > 1 {
        return rules.mixed_floor(block);
    }
    Some(floors.into_iter().max().unwrap_or_default())
}

fn check_caps(
    show: &Show,
    plan: PlanConfig,
    bus_profiles: &[BusProfile],
    aes67: bool,
) -> Vec<Reason> {
    let mut reasons = Vec::new();
    if show.rate != plan.rate {
        reasons.push(Reason {
            limit: Limit::Rate,
            needed: u64::from(show.rate.hz()),
            available: u64::from(plan.rate.hz()),
            objects: Vec::new(),
        });
    }
    if matches!(show.clock, ClockSource::Aes67 { .. }) && !aes67 {
        reasons.push(Reason {
            limit: Limit::Aes67,
            needed: 1,
            available: 0,
            objects: Vec::new(),
        });
    }
    check_patch(show, plan, &mut reasons);
    for bus in &show.buses {
        let inputs = show
            .strips()
            .filter(|strip| strip.sends().iter().any(|send| send.bus == bus.id))
            .map(|strip| u64::from(channel_count(strip.width())))
            .fold(0, u64::saturating_add);
        let supported = bus_profiles.contains(&bus.profile);
        let available = if supported {
            u64::from(bus.profile.get())
        } else {
            bus_profiles
                .iter()
                .map(|profile| u64::from(profile.get()))
                .max()
                .unwrap_or(0)
        };
        if !supported || inputs > available {
            reasons.push(Reason {
                limit: Limit::BusInputs,
                needed: if supported {
                    inputs
                } else {
                    inputs.max(u64::from(bus.profile.get()))
                },
                available,
                objects: vec![ObjectRef::Bus(bus.id)],
            });
        }
    }
    reasons
}

fn check_patch(show: &Show, plan: PlanConfig, reasons: &mut Vec<Reason>) {
    for patch in &show.patch.inputs {
        if let Ok(channel) = show.channel(patch.channel) {
            check_io(
                reasons,
                patch.input.0,
                channel.width,
                plan.io.inputs,
                Some(ObjectRef::Channel(channel.id)),
            );
        }
    }
    for patch in &show.patch.outputs {
        match patch.source {
            OutputSource::Bus(id) => {
                if let Ok(bus) = show.bus(id) {
                    check_io(
                        reasons,
                        patch.output.0,
                        bus.width,
                        plan.io.outputs,
                        Some(ObjectRef::Bus(id)),
                    );
                }
            }
            OutputSource::Cue => check_io(
                reasons,
                patch.output.0,
                Width::Stereo,
                plan.io.outputs,
                None,
            ),
            OutputSource::Direct { channel, .. } => {
                if let Ok(channel) = show.channel(channel) {
                    check_io(
                        reasons,
                        patch.output.0,
                        channel.width,
                        plan.io.outputs,
                        Some(ObjectRef::Channel(channel.id)),
                    );
                }
            }
        }
    }
}

fn check_io(
    reasons: &mut Vec<Reason>,
    first: u16,
    width: Width,
    available: u16,
    object: Option<ObjectRef>,
) {
    let needed = u64::from(first) + u64::from(channel_count(width));
    if needed > u64::from(available) {
        reasons.push(Reason {
            limit: Limit::IoChannels,
            needed,
            available: u64::from(available),
            objects: object.into_iter().collect(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::num::NonZeroU16;

    use lambda_dsp::SampleRate;
    use lambda_model::{
        Bus, BusId, BusPreset, BusSend, Channel, ChannelId, ClockSource, InputPatch, IoChannel,
        OutputPatch, ShowId, SourceSide, Tap,
    };

    use super::*;
    use crate::cost::{BudgetPercent, Op, OpCount};
    use crate::plan::{BlockFrames, IoChannels, Layout};

    fn setup() -> (Show, PlanConfig, Policy) {
        let show = Show::new(
            ShowId::generate(),
            "Admission",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let plan = PlanConfig {
            rate: show.rate,
            block: BlockFrames::new(48).unwrap(),
            io: IoChannels {
                inputs: 2,
                outputs: 2,
            },
        };
        let policy = Policy {
            pool: NonZeroU16::new(4).unwrap(),
            workers: WorkerChoice::Fewest,
            budget: BudgetPercent::DEFAULT,
        };
        (show, plan, policy)
    }

    fn tasks(count: usize) -> Vec<Vec<TaskCost>> {
        vec![vec![
            TaskCost {
                ops: vec![OpCount {
                    op: Op::Strip(Width::Mono),
                    count: 1
                }]
            };
            count
        ]]
    }

    #[test]
    fn small_show_fits_and_large_schedule_reports_the_smallest_bound() {
        let (mut show, plan, policy) = setup();
        show.channels
            .push(Channel::new(ChannelId::generate(), "Input", Width::Mono));
        let costs = Layout::new(&show, plan, crate::FxKinds::ALL)
            .costs()
            .to_vec();
        assert!(
            admit(
                &show,
                &costs,
                &CostModel::estimate(plan.rate, plan.block),
                &plan,
                &policy,
                true
            )
            .is_ok()
        );
        let model = CostModel::measured(
            plan.rate,
            plan.block,
            HashMap::from([(Op::Strip(Width::Mono), 100_000)]),
            vec![0, 10_000, 10_000, 10_000],
        );
        let reasons = admit(&show, &tasks(32), &model, &plan, &policy, true).unwrap_err();
        assert_eq!(
            reasons,
            vec![Reason {
                limit: Limit::DspBudget,
                needed: 885_000,
                available: 700_000,
                objects: vec![]
            }]
        );
    }

    #[test]
    fn chooses_the_minimal_worker_count_and_all_uses_the_pool() {
        let (show, plan, mut policy) = setup();
        let model = CostModel::measured(
            plan.rate,
            plan.block,
            HashMap::from([(Op::Strip(Width::Mono), 100_000)]),
            vec![0, 10_000, 10_000, 10_000],
        );
        let layers = [(800_000, 100_000)];
        assert_eq!(bound(&layers, &model, 1), 800_000);
        assert_eq!(bound(&layers, &model, 2), 460_000);
        assert_eq!(bound(&layers, &model, 4), 285_000);
        let admitted = admit(&show, &tasks(8), &model, &plan, &policy, true).unwrap();
        assert_eq!(admitted.workers, 2);
        assert_eq!(
            admitted.load(),
            DspLoad {
                used_ns: 460_000,
                budget_ns: 700_000
            }
        );
        policy.workers = WorkerChoice::All;
        assert_eq!(
            admit(&show, &tasks(8), &model, &plan, &policy, true)
                .unwrap()
                .workers,
            4
        );
        // A slow barrier must not make Fewest assume a monotonic bound.
        let model = CostModel::measured(
            plan.rate,
            plan.block,
            HashMap::from([(Op::Strip(Width::Mono), 100_000)]),
            vec![0, 300_000, 10_000, 900_000],
        );
        policy.workers = WorkerChoice::Fewest;
        assert_eq!(
            admit(&show, &tasks(8), &model, &plan, &policy, true)
                .unwrap()
                .workers,
            3
        );
        policy.workers = WorkerChoice::All;
        assert!(admit(&show, &tasks(8), &model, &plan, &policy, true).is_err());
    }

    #[test]
    fn bound_is_list_scheduling_rounded_up_with_empty_layer_barriers() {
        let (_, plan, _) = setup();
        let model = CostModel::measured(plan.rate, plan.block, HashMap::new(), vec![0, 7, 11]);
        assert_eq!(
            bound(&[(5, 3), (0, 0), (8, 8)], &model, 3),
            (4 + 11) + 11 + (8 + 11)
        );
        assert_eq!(bound(&[(u64::MAX, u64::MAX)], &model, 2), u64::MAX);
    }

    #[test]
    fn all_caps_report_in_order_with_the_objects_at_fault() {
        let (mut show, plan, policy) = setup();
        show.rate = SampleRate::Hz96000;
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Stereo,
            BusProfile::In32,
        );
        for _ in 0..17 {
            let mut channel = Channel::new(ChannelId::generate(), "Stereo", Width::Stereo);
            channel.sends.push(BusSend::new(bus.id, Tap::PostFader));
            channel.sends[0].on = false;
            show.channels.push(channel);
        }
        let channel_id = show.channels[0].id;
        show.patch.inputs.push(InputPatch {
            channel: channel_id,
            side: SourceSide::B,
            input: IoChannel(1),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(bus.id),
            output: IoChannel(u16::MAX),
        });
        let bus_id = bus.id;
        show.buses.push(bus);
        let reasons = check_caps(&show, plan, BUS_PROFILES, true);
        assert_eq!(
            reasons
                .iter()
                .map(|reason| reason.limit)
                .collect::<Vec<_>>(),
            [
                Limit::Rate,
                Limit::IoChannels,
                Limit::IoChannels,
                Limit::BusInputs,
            ]
        );
        assert_eq!(reasons[1].needed, 3);
        assert_eq!(reasons[1].objects, [ObjectRef::Channel(channel_id)]);
        assert_eq!(reasons[2].needed, 65_537);
        assert_eq!(reasons[2].objects, [ObjectRef::Bus(bus_id)]);
        assert_eq!(reasons[3].needed, 34);
        assert_eq!(reasons[3].available, 32);
        assert_eq!(reasons[3].objects, [ObjectRef::Bus(bus_id)]);
        let free = CostModel::free(plan.rate, plan.block);
        let live = admit(&show, &[], &free, &plan, &policy, true).unwrap_err();
        assert_eq!(live, reasons);
    }

    #[test]
    fn stereo_patch_endpoints_and_bus_profile_boundaries_are_exact() {
        let (mut show, plan, policy) = setup();
        let mut channel = Channel::new(ChannelId::generate(), "Stereo", Width::Stereo);
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Stereo,
            BusProfile::In32,
        );
        channel.sends.push(BusSend::new(bus.id, Tap::PreFader));
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Cue,
            output: IoChannel(0),
        });
        for _ in 0..16 {
            let mut source = channel.clone();
            source.id = ChannelId::generate();
            show.channels.push(source);
        }
        show.patch.inputs[0].channel = show.channels[0].id;
        show.buses.push(bus);
        let free = CostModel::free(plan.rate, plan.block);
        assert!(admit(&show, &[], &free, &plan, &policy, true).is_ok());
        show.patch.outputs[0].output = IoChannel(1);
        let reasons = admit(&show, &[], &free, &plan, &policy, true).unwrap_err();
        assert_eq!(
            reasons[0],
            Reason {
                limit: Limit::IoChannels,
                needed: 3,
                available: 2,
                objects: vec![]
            }
        );
    }

    /// The input stages of a bus and the stereo image of a stereo channel
    /// are costed: a show is refused when either does not fit, with the
    /// smallest bound as the reason.
    #[test]
    fn strip_input_ops_count_against_the_budget() {
        let (mut show, plan, policy) = setup();
        show.channels
            .push(Channel::new(ChannelId::generate(), "Wide", Width::Stereo));
        show.buses.push(Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Stereo,
            BusProfile::In32,
        ));
        let costs = Layout::new(&show, plan, crate::FxKinds::ALL)
            .costs()
            .to_vec();
        let model = |bus_input_ns, image_ns| {
            CostModel::measured(
                plan.rate,
                plan.block,
                HashMap::from([
                    (Op::Strip(Width::Stereo), 1_000),
                    (Op::IoChannel, 0),
                    (Op::BusInput(Width::Stereo), bus_input_ns),
                    (Op::StereoImage, image_ns),
                ]),
                vec![0, 10_000, 10_000, 10_000],
            )
        };
        assert!(admit(&show, &costs, &model(1_000, 1_000), &plan, &policy, true).is_ok());
        for (bus_input_ns, image_ns) in [(800_000, 1_000), (1_000, 800_000)] {
            let model = model(bus_input_ns, image_ns);
            let reasons = admit(&show, &costs, &model, &plan, &policy, true).unwrap_err();
            assert_eq!(
                reasons,
                vec![Reason {
                    limit: Limit::DspBudget,
                    needed: 803_000,
                    available: 700_000,
                    objects: vec![]
                }]
            );
        }
    }

    #[test]
    fn wrong_calibration_dimensions_are_not_used_for_admission() {
        let (show, plan, policy) = setup();
        for model in [
            CostModel::free(SampleRate::Hz96000, plan.block),
            CostModel::free(plan.rate, BlockFrames::new(96).unwrap()),
        ] {
            let reasons = admit(&show, &[], &model, &plan, &policy, true).unwrap_err();
            assert_eq!(reasons[0].limit, Limit::DspBudget);
            assert_eq!(reasons[0].needed, u64::MAX);
        }
    }
}
