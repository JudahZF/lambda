//! Remote preamps: one backend trait, and the control thread's part that
//! pushes the show's values to the devices that this engine owns.
//!
//! A backend ([`PreampBackend`]) knows some preamp targets: what each
//! offers and which engine inputs it feeds now. It takes values and
//! reports the devices' true state, at once or later. [`Preamps`] runs on
//! the control thread. On each pass it reads the reports, pushes the
//! show's values of each target that this engine owns, and builds the host
//! report part.
//!
//! This engine owns a target when the host settings name it
//! (`HostChange::PreampOwner`), the engine is in control of its protected
//! pair (a standalone engine always is), and the device takes its values.
//! Without an owner setting the host changes no device.
//!
//! A device that comes back has booted to phantom off, pad in and minimum
//! gain. The owner pushes every value again, phantom power last
//! ([`PreampValues::in_push_order`]). A value outside what the device
//! offers is clamped there: the report shows the true value, the show
//! keeps its own.
//!
//! **Gain compensation** (plan F2). When another controller steps the
//! gain of a target, the backend reports the step with the engine input
//! frame of its first sample ([`GainStep`]). An engine that does not own
//! the target keeps the opposite gain as an offset for each engine input
//! that the target feeds, and the lead applies it from that frame
//! ([`lambda_engine::runtime::InputGain`]). The offsets are outside the
//! show. Each is 0 at engine start, when the device joins or comes back,
//! and when the input stops being fed by the target (a route change): the
//! gain at that time is the reference. [`Preamps::clear`] sets one back to
//! 0 over [`CLEAR_RAMP`]. An engine restart loses them.
//!
//! The backends are [`FakePreamps`], for tests and for the development
//! option `--fake-preamps N`, and [`PhononDraft`], against the draft
//! Phonon schema ([`phonon_draft`]). Core Audio is later work.

mod fake;
pub mod phonon_draft;

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use lambda_dsp::SampleRate;
use lambda_engine::runtime::{GainAt, InputGain};
use lambda_model::{IoChannel, Preamp, PreampTarget, PreampValue, PreampValues};
use lambda_protocol::{CompensationReport, InputOffset, PreampOffer, PreampReport};

pub use fake::{FAKE_DEVICE, FakePreamps, fake_target};
pub use phonon_draft::PhononDraft;

/// The ramp of [`Preamps::clear`]: as an insert's mix ramp.
pub const CLEAR_RAMP: Duration = Duration::from_millis(10);

/// One preamp target that a backend knows.
#[derive(Clone, Debug, PartialEq)]
pub struct PreampInfo {
    /// The physical input.
    pub target: PreampTarget,
    /// The display name.
    pub name: String,
    /// The engine inputs that it feeds now.
    pub inputs: Vec<IoChannel>,
    /// What it offers.
    pub offer: PreampOffer,
}

/// The state of one target as its device reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreampState {
    /// The true values. `None`: the device does not answer.
    pub values: Option<PreampValues>,
    /// True if the device takes this controller's values; false while
    /// another controller holds it.
    pub accepts: bool,
    /// The gain step that this report announces, if it is one.
    pub step: Option<GainStep>,
}

/// One analogue gain step of a device, as the backend reports it.
///
/// The device gives the media time of the first sample at the new gain.
/// The backend maps it to `frame`, the engine input frame of that sample:
/// frame 0 is the first input frame of the running engine. The fake
/// device's media time is that frame; a Tunnel backend maps the session's
/// media clock through the Tunnel I/O ([`crate::tunnel::FrameMap`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GainStep {
    /// The gain before the step, dB.
    pub old_db: f32,
    /// The gain from the step on, dB.
    pub new_db: f32,
    /// The engine input frame of the first sample at the new gain.
    pub frame: u64,
}

/// A source of preamp targets: a fake device, or Phonon over Tunnel (a
/// draft); Core Audio later. Control thread only.
pub trait PreampBackend: Send {
    /// Every target that the backend knows now, also those whose device is
    /// away.
    fn targets(&self) -> Vec<PreampInfo>;
    /// Asks the device of `target` for one value. The device answers with a
    /// state from [`PreampBackend::poll`], at once or later.
    fn set(&mut self, target: &PreampTarget, value: PreampValue);
    /// The state reports since the last call, in arrival order. A target
    /// may have more than one.
    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)>;
    /// The targets that this engine owns now. A backend whose devices must
    /// be told who owns an input uses it; the others ignore it.
    fn set_owned(&mut self, _targets: &[PreampTarget]) {}
}

/// The values that this host pushed to a target since it last became
/// pushable, in [`PreampValues::in_push_order`] order.
type Pushed = [Option<PreampValue>; 4];

/// A change of one input's compensation offset, for the engine.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Offset {
    input: IoChannel,
    /// The new offset, dB.
    db: f32,
    /// `None`: a clear, from the next block over [`CLEAR_RAMP`].
    frame: Option<u64>,
}

/// The control thread's preamp part.
pub struct Preamps {
    backend: Option<Box<dyn PreampBackend>>,
    states: HashMap<PreampTarget, PreampState>,
    pushed: HashMap<PreampTarget, Pushed>,
    report: Vec<PreampReport>,
    /// The compensation offset of each engine input that has one, dB.
    offsets: BTreeMap<IoChannel, f32>,
    /// The engine inputs that each target fed at the last pass.
    feeds: HashMap<PreampTarget, Vec<IoChannel>>,
    /// Offset changes that wait for [`Preamps::take_gains`].
    changes: Vec<Offset>,
}

impl Preamps {
    /// The part for `backend`, or an empty one without a backend.
    pub fn new(backend: Option<Box<dyn PreampBackend>>) -> Self {
        Self {
            backend,
            states: HashMap::new(),
            pushed: HashMap::new(),
            report: Vec::new(),
            offsets: BTreeMap::new(),
            feeds: HashMap::new(),
            changes: Vec::new(),
        }
    }

    /// True if the part has a backend.
    pub fn has_backend(&self) -> bool {
        self.backend.is_some()
    }

    /// Replaces the backend, for one that starts later than the host (the
    /// Phonon draft starts with the Tunnel device). What the old one
    /// reported is forgotten; the offsets stay.
    pub fn set_backend(&mut self, backend: Box<dyn PreampBackend>) {
        self.backend = Some(backend);
        self.states.clear();
        self.pushed.clear();
        self.feeds.clear();
    }

    /// One pass: reads the device reports, pushes the values of `show`
    /// for each target in `owners` while `in_control`, follows the gain
    /// steps of the targets that this engine does not own, and builds the
    /// report. Returns true if the report or an offset changed.
    pub fn follow(&mut self, show: &[Preamp], owners: &[PreampTarget], in_control: bool) -> bool {
        let Some(backend) = self.backend.as_mut() else {
            return false;
        };
        let targets = backend.targets();
        let pending = self.changes.len();
        let owns = |target: &PreampTarget, states: &HashMap<_, PreampState>| {
            in_control
                && owners.contains(target)
                && states.get(target).is_none_or(|state| state.accepts)
        };
        for (target, state) in backend.poll() {
            let joined = state.values.is_some()
                && self
                    .states
                    .get(&target)
                    .is_none_or(|old| old.values.is_none());
            if state.values.is_none() || !state.accepts {
                self.pushed.remove(&target);
            }
            let inputs = targets
                .iter()
                .find(|info| info.target == target)
                .map_or(&[][..], |info| info.inputs.as_slice());
            if joined {
                for &input in inputs {
                    clear(&mut self.offsets, &mut self.changes, input);
                }
            }
            let step = state.step.filter(|_| !owns(&target, &self.states));
            if let Some(step) = step {
                for &input in inputs {
                    let old = self.offsets.get(&input).copied().unwrap_or(0.0);
                    // Rounded to 0.01 dB, so steps that cancel give 0.
                    let db = ((old + step.old_db - step.new_db) * 100.0).round() / 100.0;
                    if db == 0.0 {
                        self.offsets.remove(&input);
                    } else {
                        self.offsets.insert(input, db);
                    }
                    self.changes.push(Offset {
                        input,
                        db,
                        frame: Some(step.frame),
                    });
                }
            }
            self.states.insert(target, state);
        }
        for info in &targets {
            let old = self.feeds.insert(info.target.clone(), info.inputs.clone());
            for input in old.iter().flatten() {
                if !info.inputs.contains(input) {
                    clear(&mut self.offsets, &mut self.changes, *input);
                }
            }
        }
        let owned: Vec<PreampTarget> = (targets.iter())
            .filter(|info| owns(&info.target, &self.states))
            .map(|info| info.target.clone())
            .collect();
        backend.set_owned(&owned);
        for preamp in show {
            let reachable = self
                .states
                .get(&preamp.target)
                .is_some_and(|state| state.values.is_some());
            if !reachable || !owns(&preamp.target, &self.states) {
                self.pushed.remove(&preamp.target);
                continue;
            }
            let pushed = self.pushed.entry(preamp.target.clone()).or_default();
            for (slot, value) in pushed.iter_mut().zip(preamp.values.in_push_order()) {
                if *slot != Some(value) {
                    backend.set(&preamp.target, value);
                    *slot = Some(value);
                }
            }
        }
        let report: Vec<PreampReport> = targets
            .into_iter()
            .map(|info| PreampReport {
                owner: owns(&info.target, &self.states),
                state: self.states.get(&info.target).and_then(|state| state.values),
                target: info.target,
                name: info.name,
                inputs: info.inputs,
                offer: info.offer,
            })
            .collect();
        let changed = report != self.report || self.changes.len() != pending;
        self.report = report;
        changed
    }

    /// The host report part of the last pass.
    pub fn report(&self) -> &[PreampReport] {
        &self.report
    }

    /// Sets the offset of `input` back to 0 over [`CLEAR_RAMP`]: the gain
    /// now is the new reference. Returns true if it had one.
    pub fn clear(&mut self, input: IoChannel) -> bool {
        clear(&mut self.offsets, &mut self.changes, input)
    }

    /// Forgets every offset, for a new engine: its inputs start at unity.
    pub fn engine_started(&mut self) {
        self.offsets.clear();
        self.changes.clear();
    }

    /// The input gain records of the offset changes since the last call,
    /// in order, for an engine at `rate`.
    pub fn take_gains(&mut self, rate: SampleRate) -> Vec<InputGain> {
        let ramp = u32::try_from(CLEAR_RAMP.as_micros() * u128::from(rate.hz()) / 1_000_000)
            .unwrap_or(u32::MAX);
        self.changes
            .drain(..)
            .map(|change| InputGain {
                input: change.input,
                gain: 10.0_f32.powf(change.db / 20.0),
                at: change.frame.map_or(GainAt::Next, GainAt::Frame),
                ramp: if change.frame.is_some() { 0 } else { ramp },
            })
            .collect()
    }

    /// The host report's compensation part, with the engine's counts of
    /// late records. `None` while no input has an offset and none was
    /// late.
    pub fn compensation(&self, late: u64, late_frames: u64) -> Option<CompensationReport> {
        let offsets: Vec<InputOffset> = (self.offsets.iter())
            .map(|(&input, &db)| InputOffset { input, db })
            .collect();
        (!offsets.is_empty() || late > 0).then_some(CompensationReport {
            offsets,
            late,
            late_frames,
        })
    }
}

/// Removes the offset of `input` and queues a clear. Returns true if it had
/// one.
fn clear(
    offsets: &mut BTreeMap<IoChannel, f32>,
    changes: &mut Vec<Offset>,
    input: IoChannel,
) -> bool {
    let had = offsets.remove(&input).is_some();
    if had {
        changes.push(Offset {
            input,
            db: 0.0,
            frame: None,
        });
    }
    had
}

#[cfg(test)]
mod tests;
