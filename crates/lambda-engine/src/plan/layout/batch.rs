//! Channel batches: channels with the same inserts share tasks, so that
//! equal kernels run side by side in SIMD lanes (architecture section 5,
//! "Channel batches in SIMD lanes").

use std::cmp::Reverse;
use std::num::NonZeroU16;

use lambda_dsp::fx::batch::{FEWEST_LANES, LANES, batches};
use lambda_model::Show;
use lambda_protocol::Reason;

use super::{Job, Layout, Plans, job_cost};
use crate::cost::{Admission, CostModel, Policy, Schedule, TaskCost, WorkerChoice, admit_layout};
use crate::plan::IoChannels;
use crate::rack::RackRules;

/// The signals of half a batch.
const HALF: usize = LANES / 2;

/// The tasks of a layout, by layer then task index: the job of each, and
/// its cost. The costs end with the output assembly, which has no job.
struct Tasks {
    layers: Vec<Vec<Job>>,
    costs: Vec<Vec<TaskCost>>,
}

/// [`admit_layout`], then channel batches in `layout` where they are safe.
///
/// Admission prices a batch as its channels alone, because the parameters of
/// all of them can move in one block. So a batch never helps a show to be
/// admitted: the worker count and the reasons are those of the layout with
/// no batch, and so is the bound, which tells how near the limit is.
///
/// A batch is a larger task, so with more than one worker a layer can take
/// longer while everything moves. The batches stay only if the show with
/// them fits the same budget at the same worker count; else smaller ones may.
///
/// # Errors
///
/// As [`admit_layout`].
pub(crate) fn admit_batched(
    show: &Show,
    layout: &mut Layout,
    model: &CostModel,
    clock: IoChannels,
    limits: Schedule,
    aes67: bool,
    rules: Option<&RackRules>,
) -> Result<Admission, Vec<Reason>> {
    let admit = |layout: &mut Layout, policy| {
        admit_layout(show, layout, model, clock, policy, aes67, rules)
    };
    let admission = admit(layout, limits)?;
    let policy = limits.policy;
    let chosen = Policy {
        pool: u16::try_from(admission.workers)
            .ok()
            .and_then(NonZeroU16::new)
            .unwrap_or(policy.pool),
        workers: WorkerChoice::All,
        ..policy
    };
    // The last tasks of a layer decide how evenly its workers end. So there
    // is a small batch for each worker at the end, and if that does not fit,
    // every batch is small. Above budget a batch must not raise the bound.
    let halves = if admission.workers == 1 {
        [0, 0]
    } else {
        [admission.workers, usize::MAX]
    };
    for halves in halves {
        let Some(batched) = layout.batched(halves) else {
            return Ok(admission);
        };
        let alone = layout.replace_tasks(batched);
        if admit(
            layout,
            Schedule {
                policy: chosen,
                previous_ns: admission.bound_ns,
            },
        )
        .is_ok()
        {
            return Ok(admission);
        }
        layout.replace_tasks(alone);
    }
    // The window of each rack follows the tasks that run.
    admit(layout, limits)
}

impl Layout {
    fn replace_tasks(&mut self, tasks: Tasks) -> Tasks {
        Tasks {
            layers: std::mem::replace(&mut self.layers, tasks.layers),
            costs: std::mem::replace(&mut self.costs, tasks.costs),
        }
    }

    /// The tasks with the channels of each layer that run the same inserts in
    /// batches of up to [`LANES`] signals ([`Job::Batch`]), but for the
    /// lightest `halves` full batches of a layer, which are split in two. A
    /// channel with a plug-in rack or in an automix group stays as it is.
    /// `None` if no channels run the same inserts.
    fn batched(&self, halves: usize) -> Option<Tasks> {
        let plans = Plans {
            strips: &self.strips,
            fx: &self.fx,
            racks: &self.racks,
            sources: &self.sources,
            keys: &self.keys,
            outputs: &self.outputs,
            signals: &self.signals,
            automix: &self.automix,
            rate: self.config.rate,
            block: u32::from(self.config.block.get()),
        };
        // The order of the tasks of a layer: the heaviest first, as in
        // [`super::layers`].
        let model = CostModel::estimate(self.config.rate, self.config.block);
        let mut costs = self.costs.clone();
        let mut found = false;
        let layers = (self.layers.iter().zip(&mut costs))
            .map(|(jobs, costs)| {
                let batches = self.layer_batches(jobs, halves, |batch| {
                    model.task_ns(&job_cost(batch, &plans, self.cues))
                });
                if batches.is_empty() {
                    return jobs.clone();
                }
                found = true;
                let mut tasks: Vec<(Job, TaskCost)> = (without(jobs, &batches).into_iter())
                    .chain(batches.into_iter().map(Job::Batch))
                    .map(|job| {
                        let cost = job_cost(&job, &plans, self.cues);
                        (job, cost)
                    })
                    .collect();
                tasks.sort_by_cached_key(|(_, cost)| Reverse(model.task_ns(cost)));
                let jobs;
                (jobs, *costs) = tasks.into_iter().unzip();
                jobs
            })
            .collect();
        found.then_some(Tasks { layers, costs })
    }

    /// The batches of the layer with `jobs`: channels in show order, each in
    /// one batch at most.
    fn layer_batches(
        &self,
        jobs: &[Job],
        halves: usize,
        weight: impl Fn(&Job) -> u64,
    ) -> Vec<Vec<usize>> {
        let lanes = |batch: &[usize]| batch.len() * self.strips[batch[0]].width.channels();
        let mut channels: Vec<usize> = (jobs.iter())
            .filter_map(|job| match job {
                Job::Channels(range) => Some(range.clone()),
                _ => None,
            })
            .flatten()
            .filter(|&channel| self.has_batch(channel))
            .collect();
        channels.sort_unstable();
        let mut batches: Vec<Vec<usize>> = Vec::new();
        for channel in channels {
            let room = LANES - self.strips[channel].width.channels();
            let open = (batches.iter_mut())
                .find(|batch| lanes(batch) <= room && self.run_alike(batch[0], channel));
            match open {
                Some(batch) => batch.push(channel),
                None => batches.push(vec![channel]),
            }
        }
        batches.retain(|batch| lanes(batch) >= FEWEST_LANES);
        batches.sort_by_cached_key(|batch| weight(&Job::Batch(batch.clone())));
        let mut split = Vec::new();
        let full = |batch: &&mut Vec<usize>| lanes(batch) >= HALF + FEWEST_LANES;
        for batch in batches.iter_mut().filter(full).take(halves) {
            let half = HALF / self.strips[batch[0]].width.channels();
            split.push(batch.split_off(half));
        }
        batches.extend(split);
        batches
    }

    /// True if the channel at `strip` has an insert that can run in a batch,
    /// and no rack.
    fn has_batch(&self, strip: usize) -> bool {
        let plan = &self.strips[strip];
        plan.racks.is_empty()
            && (self.fx[plan.inserts.clone()].iter()).any(|fx| fx.active && batches(fx.kind))
    }

    /// True if the strips at `a` and `b` have the same width and the same
    /// kinds of inserts, in the same order.
    fn run_alike(&self, a: usize, b: usize) -> bool {
        let kinds = |strip: usize| {
            let inserts = self.strips[strip].inserts.clone();
            self.fx[inserts].iter().map(|fx| (fx.kind, fx.active))
        };
        self.strips[a].width == self.strips[b].width && kinds(a).eq(kinds(b))
    }
}

/// `jobs` without the channels of `batches`.
fn without(jobs: &[Job], batches: &[Vec<usize>]) -> Vec<Job> {
    let moved = |channel: &usize| batches.iter().any(|batch| batch.contains(channel));
    let mut rest = Vec::new();
    for job in jobs {
        let Job::Channels(range) = job else {
            rest.push(job.clone());
            continue;
        };
        // The runs of channels between those that moved.
        let mut start = range.start;
        for end in range.clone().filter(moved).chain([range.end]) {
            if start < end {
                rest.push(Job::Channels(start..end));
            }
            start = end + 1;
        }
    }
    rest
}
