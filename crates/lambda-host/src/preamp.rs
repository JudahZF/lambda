//! Remote preamps: one backend trait, and the control thread's part that
//! pushes the show's values to the devices that this engine owns.
//!
//! A backend ([`PreampBackend`]) knows some preamp targets: what each
//! offers and which engine inputs it feeds now. It takes values and
//! reports the devices' true state, at once or later. [`Preamps`] runs on
//! the control thread. On each pass it polls the backend first, then reads
//! the targets and routes, checks every report, pushes the values of each
//! target that this engine owns, and builds the host report part.
//!
//! **Owner.** A protected pair is one owner. The pair owns a target when
//! the device names this controller's identity as its holder, or names no
//! holder and the host settings name the target
//! (`HostChange::PreampOwner`). Only the engine of the pair that is in
//! control pushes, and only to a target that its own settings name.
//! Without an owner setting the host changes no device.
//!
//! **Gain, pad and high-pass** follow the show. A value counts as pushed
//! only when the device's report shows it (or the device's nearest offered
//! value); until then the host sends it again with a back-off from
//! [`CONFIRM_WAIT`] to [`MAX_BACKOFF`], and the report lists it as not
//! confirmed after [`CONFIRM_WAIT`]. When several values change, the ones
//! that lower the level go first ([`lambda_model::LevelChange`]); the ones
//! that raise it wait until the device has confirmed those. A device that
//! does not confirm keeps the raising change unsent.
//!
//! **Phantom power** changes a device only for an operator's own phantom
//! edit ([`Preamps::phantom_action`]) while this engine pushes the target,
//! and for the re-push to a device that rebooted of the phantom state that
//! this engine had confirmed on it in this run. An action stays in force
//! for [`PHANTOM_WINDOW`] while it is not confirmed. Every other way the
//! show's phantom power comes to differ from the device's (a show load, a
//! recall, an ownership change, a takeover, a new target, a route change, an
//! engine start) changes nothing: the report gives the difference
//! (`PreampReport::phantom_differs`). Phantom on waits for gain, pad and
//! high-pass to be confirmed; phantom off goes at once.
//!
//! **Gain compensation** (plan F2). When another controller steps the
//! gain of a target, the backend reports the step with the engine input
//! frame of its first sample ([`GainStep`]). An engine whose pair does not
//! own the target keeps the opposite gain as an offset for each engine
//! input that the target feeds, and the lead applies it from that frame
//! ([`lambda_engine::runtime::InputGain`]). An offset stays within the
//! device's gain span. The offsets are outside the show. Each is 0 at
//! engine start; it clears when the device reports a new boot or a restore
//! step, when the engine input gets another source (a route change, in the
//! pass that sees it), and on [`Preamps::clear`]. A link outage keeps it:
//! the device did not change its gain. An engine restart loses them.
//!
//! **Hostile reports.** Every report is checked against the target's
//! offer; a report that is not finite or is outside it is dropped and
//! counted (`CompensationReport::rejected`).
//!
//! The backends are [`FakePreamps`], for tests and for the development
//! option `--fake-preamps N`, and [`PhononDraft`], against the draft
//! Phonon schema ([`phonon_draft`]). Core Audio is later work.

mod fake;
pub mod phonon_draft;

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use lambda_dsp::SampleRate;
use lambda_engine::runtime::{GainAt, InputGain};
use lambda_model::{IoChannel, LevelChange, Preamp, PreampTarget, PreampValue, PreampValues};
use lambda_protocol::{CompensationReport, InputOffset, PreampOffer, PreampReport};

pub use fake::{FAKE_DEVICE, FakePreamps, fake_target};
pub use phonon_draft::PhononDraft;

/// The ramp of [`Preamps::clear`]: as an insert's mix ramp.
pub const CLEAR_RAMP: Duration = Duration::from_millis(10);

/// How long a sent value may wait for the device's report before the host
/// reports it not confirmed and sends it again. The back-off doubles from
/// here.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(1);

/// The longest back-off between two sends of one value.
pub const MAX_BACKOFF: Duration = Duration::from_secs(8);

/// How long an operator's phantom action stays in force while the device
/// has not confirmed it. Then the host stops, and the report gives the
/// difference: a switch much later than the press would surprise.
pub const PHANTOM_WINDOW: Duration = Duration::from_secs(10);

/// A gain report may be this far outside the offer and still count: the
/// rounding of a wire format.
const GAIN_SLACK: f32 = 0.05;

/// The same for a high-pass frequency, Hz.
const HIGH_PASS_SLACK: f32 = 0.5;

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

/// Who holds a target on its device: who may set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Holder {
    /// Nobody: any controller may set it (a fake or a local device), or no
    /// controller claimed it yet.
    #[default]
    Nobody,
    /// This controller's identity, which both engines of a protected pair
    /// share.
    Us,
    /// Another controller.
    Other,
}

/// The state of one target as its device reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreampState {
    /// The true values. `None`: the device does not answer.
    pub values: Option<PreampValues>,
    /// Who holds the target.
    pub holder: Holder,
    /// The device's boot number: a new one tells that it booted, so it is
    /// at its boot state.
    pub boot: u64,
    /// The gain step that this report announces, if it is one.
    pub step: Option<GainStep>,
    /// True if the report is a restore: the owner's first gain after a
    /// boot. Its gain is the new compensation reference.
    pub restore: bool,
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
    /// state from [`PreampBackend::poll`] once the value is in effect, or
    /// not at all if the request was lost.
    fn set(&mut self, target: &PreampTarget, value: PreampValue);
    /// The state reports since the last call, in arrival order. A target
    /// may have more than one.
    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)>;
    /// The targets that this engine's pair owns now. A backend whose
    /// devices must be told who owns an input uses it; the others ignore
    /// it.
    fn set_owned(&mut self, _targets: &[PreampTarget]) {}
    /// Device messages that the backend dropped: not in its schema, or out
    /// of range.
    fn rejected(&self) -> u64 {
        0
    }
}

/// A value that this host sent and the device has not confirmed.
#[derive(Clone, Copy, Debug)]
struct Sent {
    value: PreampValue,
    /// The last send.
    at: Instant,
    /// Sends after the first.
    tries: u32,
}

/// What the host knows of one target's device.
#[derive(Debug, Default)]
struct Device {
    /// The last report.
    state: Option<PreampState>,
    /// The boot number of the last report with values.
    boot: Option<u64>,
    /// The unconfirmed value of each kind: gain, pad, high-pass, phantom.
    sent: [Option<Sent>; 4],
    /// The phantom power that this host switches the device to now, and
    /// when the action started.
    phantom: Option<(bool, Instant)>,
    /// The phantom power that this engine confirmed on the device, as the
    /// pushing owner, while it agreed with the show.
    confirmed: Option<bool>,
    /// The device rebooted since the last push pass.
    rebooted: bool,
    /// Since when the device has differed from a value that this host
    /// wants.
    differs: Option<Instant>,
}

impl Device {
    /// Forgets what this host pushed, wants and confirmed: the engine does
    /// not push the target now. The report and the boot number stay.
    fn forget_push(&mut self) {
        *self = Self {
            state: self.state,
            boot: self.boot,
            ..Self::default()
        };
    }
}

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
    devices: HashMap<PreampTarget, Device>,
    report: Vec<PreampReport>,
    /// The compensation offset of each engine input that has one, dB.
    offsets: BTreeMap<IoChannel, f32>,
    /// The target that fed each engine input at the last pass.
    sources: BTreeMap<IoChannel, PreampTarget>,
    /// Offset changes that wait for [`Preamps::take_gains`].
    changes: Vec<Offset>,
    /// Operators' phantom actions that wait for the next pass.
    actions: Vec<(PreampTarget, bool)>,
    /// Reports that this part dropped.
    rejected: u64,
}

/// The kind index of `value` in [`Device::sent`].
const fn kind(value: PreampValue) -> usize {
    match value {
        PreampValue::Gain(_) => 0,
        PreampValue::Pad(_) => 1,
        PreampValue::HighPass(_) => 2,
        PreampValue::Phantom(_) => 3,
    }
}

/// True if the device's `values` show `value`.
fn shows(values: &PreampValues, value: PreampValue) -> bool {
    match value {
        PreampValue::Gain(db) => (values.gain_db - db).abs() < GAIN_SLACK,
        PreampValue::Pad(on) => values.pad == on,
        PreampValue::Phantom(on) => values.phantom == on,
        PreampValue::HighPass(hz) => match (hz, values.high_pass_hz) {
            (None, None) => true,
            (Some(a), Some(b)) => (a - b).abs() < HIGH_PASS_SLACK,
            _ => false,
        },
    }
}

/// The lowest and highest gain of `offer`, dB.
fn gain_range(offer: &PreampOffer) -> Option<(f32, f32)> {
    let min = offer.gain.first()?.min;
    let max = offer.gain.iter().map(|span| span.max).fold(min, f32::max);
    Some((min, max))
}

/// True if `state` holds only values that `offer` can give: finite, and
/// inside its ranges with the slack of a wire format.
fn plausible(state: &PreampState, offer: &PreampOffer) -> bool {
    let gain = |db: f32| {
        gain_range(offer).is_some_and(|(min, max)| {
            db.is_finite() && (min - GAIN_SLACK..=max + GAIN_SLACK).contains(&db)
        })
    };
    let values = state.values.is_none_or(|values| {
        let high_pass = match (values.high_pass_hz, offer.high_pass) {
            (None, _) => true,
            (Some(hz), Some(range)) => {
                (range.min_hz - HIGH_PASS_SLACK..=range.max_hz + HIGH_PASS_SLACK).contains(&hz)
            }
            (Some(_), None) => false,
        };
        (offer.gain.is_empty() || gain(values.gain_db)) && high_pass
    });
    let step = state
        .step
        .is_none_or(|step| gain(step.old_db) && gain(step.new_db));
    values && step
}

/// True if this engine's pair owns `target`, held by `holder`.
fn pair_owns(owners: &[PreampTarget], target: &PreampTarget, holder: Holder) -> bool {
    match holder {
        Holder::Us => true,
        Holder::Nobody => owners.contains(target),
        Holder::Other => false,
    }
}

impl Preamps {
    /// The part for `backend`, or an empty one without a backend.
    pub fn new(backend: Option<Box<dyn PreampBackend>>) -> Self {
        Self {
            backend,
            devices: HashMap::new(),
            report: Vec::new(),
            offsets: BTreeMap::new(),
            sources: BTreeMap::new(),
            changes: Vec::new(),
            actions: Vec::new(),
            rejected: 0,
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
        self.devices.clear();
        self.sources.clear();
    }

    /// Removes the backend and clears every offset: nothing that it
    /// reported may change an engine input any more. Returns true if it
    /// had one.
    pub fn remove_backend(&mut self) -> bool {
        let had = self.backend.take().is_some();
        self.devices.clear();
        self.sources.clear();
        self.report.clear();
        self.actions.clear();
        let inputs: Vec<IoChannel> = self.offsets.keys().copied().collect();
        for input in inputs {
            clear(&mut self.offsets, &mut self.changes, input);
        }
        had
    }

    /// An operator's own phantom edit of `target`: the show's phantom
    /// power is `on` now. The next pass switches the device if this engine
    /// pushes the target then; otherwise nothing changes.
    pub fn phantom_action(&mut self, target: PreampTarget, on: bool) {
        self.actions.push((target, on));
    }

    /// One pass at `now`: polls the backend, reads its targets, follows the
    /// route changes and the gain steps, pushes the values of `show` for
    /// each target in `owners` while `in_control`, and builds the report.
    /// Returns true if the report or an offset changed.
    pub fn follow(
        &mut self,
        show: &[Preamp],
        owners: &[PreampTarget],
        in_control: bool,
        now: Instant,
    ) -> bool {
        let Some(backend) = self.backend.as_mut() else {
            self.actions.clear();
            return false;
        };
        let reports = backend.poll();
        let targets = backend.targets();
        let pending = self.changes.len();
        let moved = self.follow_routes(&targets);
        self.follow_reports(reports, &targets, owners, &moved);

        let holder = |devices: &HashMap<PreampTarget, Device>, target: &PreampTarget| {
            (devices.get(target).and_then(|device| device.state))
                .map_or(Holder::Nobody, |state| state.holder)
        };
        let owned: Vec<PreampTarget> = (targets.iter())
            .filter(|info| {
                owners.contains(&info.target)
                    && pair_owns(owners, &info.target, holder(&self.devices, &info.target))
            })
            .map(|info| info.target.clone())
            .collect();
        let pushed: Vec<PreampTarget> = if in_control {
            owned.clone()
        } else {
            Vec::new()
        };
        let mut wanted = self.push_show(show, &targets, &owned, &pushed, now);

        let report: Vec<PreampReport> = targets
            .into_iter()
            .map(|info| {
                let (unconfirmed, phantom_differs) =
                    wanted.remove(&info.target).unwrap_or_default();
                PreampReport {
                    owner: pushed.contains(&info.target),
                    state: (self.devices.get(&info.target))
                        .and_then(|device| device.state)
                        .and_then(|state| state.values),
                    target: info.target,
                    name: info.name,
                    inputs: info.inputs,
                    offer: info.offer,
                    unconfirmed,
                    phantom_differs,
                }
            })
            .collect();
        let changed = report != self.report || self.changes.len() != pending;
        self.report = report;
        changed
    }

    /// Follows the routes: an engine input with another source than at the
    /// last pass has its offset cleared now. Returns those inputs.
    fn follow_routes(&mut self, targets: &[PreampInfo]) -> Vec<IoChannel> {
        let mut sources = BTreeMap::new();
        for info in targets {
            for &input in &info.inputs {
                sources.entry(input).or_insert_with(|| info.target.clone());
            }
        }
        let mut moved = Vec::new();
        for (input, old) in &self.sources {
            if sources.get(input) != Some(old) {
                clear(&mut self.offsets, &mut self.changes, *input);
                moved.push(*input);
            }
        }
        self.sources = sources;
        moved
    }

    /// Checks and keeps each report: a reboot or a restore clears the
    /// offsets of the target's inputs, and a step of a target that the
    /// pair does not own changes them. The inputs in `moved` got a new
    /// source in this pass and take no step.
    fn follow_reports(
        &mut self,
        reports: Vec<(PreampTarget, PreampState)>,
        targets: &[PreampInfo],
        owners: &[PreampTarget],
        moved: &[IoChannel],
    ) {
        for (target, state) in reports {
            let Some(info) = targets.iter().find(|info| info.target == target) else {
                self.rejected += 1;
                continue;
            };
            if !plausible(&state, &info.offer) {
                self.rejected += 1;
                continue;
            }
            let device = self.devices.entry(target.clone()).or_default();
            if state.values.is_some() {
                if device.boot.is_some_and(|boot| boot != state.boot) {
                    device.rebooted = true;
                    device.sent = [None; 4];
                    device.phantom = None;
                }
                device.boot = Some(state.boot);
            }
            let fed = info.inputs.iter().filter(|input| !moved.contains(input));
            if device.rebooted || state.restore {
                for &input in fed.clone() {
                    clear(&mut self.offsets, &mut self.changes, input);
                }
            }
            if let Some(step) = state.step
                && !pair_owns(owners, &target, state.holder)
                && let Some((min, max)) = gain_range(&info.offer)
            {
                let span = max - min;
                for &input in fed {
                    let old = self.offsets.get(&input).copied().unwrap_or(0.0);
                    let db = (old + step.old_db - step.new_db).clamp(-span, span);
                    // Rounded to 0.01 dB, so steps that cancel give 0.
                    let db = (db * 100.0).round() / 100.0;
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
            device.state = Some(state);
        }
    }

    /// Tells the backend the targets that the pair owns, and pushes the
    /// show's values of each target in `pushed` (this engine is in control
    /// and owns it), with the operators' phantom actions of this pass.
    /// Every other target forgets what was pushed. Returns the report's
    /// unconfirmed values and phantom difference of each pushed target.
    fn push_show(
        &mut self,
        show: &[Preamp],
        targets: &[PreampInfo],
        owned: &[PreampTarget],
        pushed: &[PreampTarget],
        now: Instant,
    ) -> HashMap<PreampTarget, (Vec<PreampValue>, Option<bool>)> {
        let actions = std::mem::take(&mut self.actions);
        let mut wanted = HashMap::new();
        let Some(backend) = self.backend.as_deref_mut() else {
            return wanted;
        };
        backend.set_owned(owned);
        for preamp in show {
            let Some(info) = targets.iter().find(|info| info.target == preamp.target) else {
                continue;
            };
            let device = self.devices.entry(preamp.target.clone()).or_default();
            if !pushed.contains(&preamp.target) {
                device.forget_push();
                continue;
            }
            let rebooted = std::mem::take(&mut device.rebooted);
            let Some(current) = device.state.and_then(|state| state.values) else {
                continue;
            };
            let show_values = preamp.values;
            if let Some(&(_, on)) = actions.iter().rev().find(|(t, _)| *t == preamp.target) {
                device.phantom = Some((on, now));
            }
            if rebooted && show_values.phantom && device.confirmed == Some(true) {
                device.phantom = Some((true, now));
            }
            if let Some((on, since)) = device.phantom
                && (current.phantom == on
                    || on != show_values.phantom
                    || now.saturating_duration_since(since) >= PHANTOM_WINDOW)
            {
                device.phantom = None;
                device.sent[kind(PreampValue::Phantom(on))] = None;
            }
            if current.phantom == show_values.phantom {
                device.confirmed = Some(current.phantom);
            }
            let report = push(
                backend,
                device,
                info,
                &preamp.target,
                show_values,
                current,
                now,
            );
            wanted.insert(preamp.target.clone(), report);
        }
        // A target that the show does not name keeps nothing of a push: a
        // preamp that comes back to the show (an undo, a show load) must not
        // find a reboot or a phantom state to restore.
        for (target, device) in &mut self.devices {
            if !show.iter().any(|preamp| preamp.target == *target) {
                device.forget_push();
            }
        }
        wanted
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
    /// late records. `None` while no input has an offset, none was late
    /// and no report was dropped.
    pub fn compensation(&self, late: u64, late_frames: u64) -> Option<CompensationReport> {
        let offsets: Vec<InputOffset> = (self.offsets.iter())
            .map(|(&input, &db)| InputOffset { input, db })
            .collect();
        let rejected = self.rejected
            + self
                .backend
                .as_ref()
                .map_or(0, |backend| backend.rejected());
        (!offsets.is_empty() || late > 0 || rejected > 0).then_some(CompensationReport {
            offsets,
            late,
            late_frames,
            rejected,
        })
    }
}

/// Pushes the values of one target that this engine pushes, at `now`: the
/// show's gain, pad and high-pass, with the changes that lower the level
/// before those that raise it, and the phantom power of an action. Returns
/// the report's unconfirmed values and phantom difference.
fn push(
    backend: &mut dyn PreampBackend,
    device: &mut Device,
    info: &PreampInfo,
    target: &PreampTarget,
    show: PreampValues,
    current: PreampValues,
    now: Instant,
) -> (Vec<PreampValue>, Option<bool>) {
    let offer = &info.offer;
    let levels = [
        (!offer.gain.is_empty()).then(|| PreampValue::Gain(offer.nearest_gain(show.gain_db))),
        offer.pad.then_some(PreampValue::Pad(show.pad)),
        Some(PreampValue::HighPass(
            offer.nearest_high_pass(show.high_pass_hz),
        )),
    ];
    let mut differing = Vec::new();
    for value in levels.into_iter().flatten() {
        if shows(&current, value) {
            device.sent[kind(value)] = None;
        } else {
            differing.push(value);
        }
    }
    let lowers = differing
        .iter()
        .any(|value| value.level_change(&current) == LevelChange::Lowers);
    let mut held = Vec::new();
    for &value in &differing {
        let change = value.level_change(&current);
        if lowers && change == LevelChange::Raises {
            held.push(value);
        } else {
            send(backend, device, target, value, now);
        }
    }
    // A device without phantom power gets no phantom set.
    let phantom = (device.phantom)
        .filter(|_| offer.phantom)
        .map(|(on, _)| PreampValue::Phantom(on));
    if let Some(value) = phantom {
        // Phantom on waits until gain, pad and high-pass are confirmed.
        if value == PreampValue::Phantom(false) || differing.is_empty() {
            send(backend, device, target, value, now);
        } else {
            held.push(value);
        }
    }
    let waiting: Vec<PreampValue> = differing.iter().copied().chain(phantom).collect();
    if waiting.is_empty() {
        device.differs = None;
    } else {
        device.differs.get_or_insert(now);
    }
    let late = device
        .differs
        .is_some_and(|since| now.saturating_duration_since(since) >= CONFIRM_WAIT);
    let unconfirmed = if late { waiting } else { Vec::new() };
    let differs = (offer.phantom && phantom.is_none() && current.phantom != show.phantom)
        .then_some(show.phantom);
    (unconfirmed, differs)
}

/// Sends `value` unless the same value waits for its back-off.
fn send(
    backend: &mut dyn PreampBackend,
    device: &mut Device,
    target: &PreampTarget,
    value: PreampValue,
    now: Instant,
) {
    let slot = &mut device.sent[kind(value)];
    let tries = match *slot {
        Some(sent) if sent.value == value => {
            let backoff = CONFIRM_WAIT
                .saturating_mul(1 << sent.tries.min(8))
                .min(MAX_BACKOFF);
            if now.saturating_duration_since(sent.at) < backoff {
                return;
            }
            sent.tries.saturating_add(1)
        }
        _ => 0,
    };
    backend.set(target, value);
    *slot = Some(Sent {
        value,
        at: now,
        tries,
    });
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
