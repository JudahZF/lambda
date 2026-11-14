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
//! The only backend now is [`FakePreamps`], for tests and for the
//! development option `--fake-preamps N`. The Tunnel (Phonon) and Core
//! Audio backends and gain compensation are later work.

mod fake;

use std::collections::HashMap;

use lambda_model::{IoChannel, Preamp, PreampTarget, PreampValue, PreampValues};
use lambda_protocol::{PreampOffer, PreampReport};

pub use fake::{FAKE_DEVICE, FakePreamps, fake_target};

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
    /// The device's media time of the change, for gain compensation.
    /// `None`: not known (the fake device).
    pub media_time: Option<u64>,
}

/// A source of preamp targets: a fake device now; Tunnel (Phonon) and
/// Core Audio later. Control thread only.
pub trait PreampBackend: Send {
    /// Every target that the backend knows now, also those whose device is
    /// away.
    fn targets(&self) -> Vec<PreampInfo>;
    /// Asks the device of `target` for one value. The device answers with a
    /// state from [`PreampBackend::poll`], at once or later.
    fn set(&mut self, target: &PreampTarget, value: PreampValue);
    /// The state reports since the last call, in arrival order.
    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)>;
}

/// The values that this host pushed to a target since it last became
/// pushable, in [`PreampValues::in_push_order`] order.
type Pushed = [Option<PreampValue>; 4];

/// The control thread's preamp part.
pub struct Preamps {
    backend: Option<Box<dyn PreampBackend>>,
    states: HashMap<PreampTarget, PreampState>,
    pushed: HashMap<PreampTarget, Pushed>,
    report: Vec<PreampReport>,
}

impl Preamps {
    /// The part for `backend`, or an empty one without a backend.
    pub fn new(backend: Option<Box<dyn PreampBackend>>) -> Self {
        Self {
            backend,
            states: HashMap::new(),
            pushed: HashMap::new(),
            report: Vec::new(),
        }
    }

    /// One pass: reads the device reports, pushes the values of `show`
    /// for each target in `owners` while `in_control`, and builds the
    /// report. Returns true if the report changed.
    pub fn follow(&mut self, show: &[Preamp], owners: &[PreampTarget], in_control: bool) -> bool {
        let Some(backend) = self.backend.as_mut() else {
            return false;
        };
        for (target, state) in backend.poll() {
            if state.values.is_none() || !state.accepts {
                self.pushed.remove(&target);
            }
            self.states.insert(target, state);
        }
        let owns = |target: &PreampTarget, states: &HashMap<_, PreampState>| {
            in_control
                && owners.contains(target)
                && states.get(target).is_none_or(|state| state.accepts)
        };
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
        let report: Vec<PreampReport> = backend
            .targets()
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
        let changed = report != self.report;
        self.report = report;
        changed
    }

    /// The host report part of the last pass.
    pub fn report(&self) -> &[PreampReport] {
        &self.report
    }
}

#[cfg(test)]
mod tests;
