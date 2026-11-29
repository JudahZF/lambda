//! Remote preamps: one backend trait, and the control thread's part that
//! pushes the show's values to the devices that this engine owns.
//!
//! A backend ([`PreampBackend`]) knows some preamp targets: what each
//! offers and which engine inputs it feeds now. It takes values and
//! reports the devices' true state, at once or later. [`Preamps`] holds
//! several backends at once, each under a [`BackendKey`] and with its own
//! device states: the fake device, the Phonon draft and each preamp driver
//! that is on ([`drivers`]). A backend is added and removed without a
//! change to the others. [`Preamps`] runs on the control thread. On each
//! pass it polls every backend first, then reads the targets and routes,
//! checks every offer and report, pushes the values of each target that
//! this engine owns, and builds the host report part.
//!
//! **Confirmation.** A backend that numbers its requests (a driver:
//! [`PreampBackend::set`] gives the number) confirms a value only with a
//! report that shows it and whose `done` ([`PreampState::done`]) is at
//! least the number of this host's newest request of that kind for the
//! target: the driver has finished every request up to it, so no older
//! request can still land. A report with a `done` that reaches the number
//! but shows another value says that the request is over without effect
//! (dropped, or written and not taken): the host sends it again at once,
//! not after its back-off. A report without a `done` confirms no numbered
//! request: a driver that does not number keeps its values "not
//! confirmed". A backend that does not number (the fake device, the
//! Phonon draft) confirms a value with any report that shows it.
//!
//! **Owner.** A protected pair is one owner. The pair owns a target when
//! the device names this controller's identity as its holder, or names no
//! holder and the host settings name the target
//! (`HostChange::PreampOwner`). Only the engine of the pair that is in
//! control pushes, and only to a target that its own settings name.
//! Without an owner setting the host changes no device. A preamp that
//! moves to another target (`Edit::MovePreamp`) takes this host's owner
//! entry with it: the moves of one pass apply at once, as one mapping
//! ([`move_owners`]).
//!
//! **Offers.** Each offer is checked before use
//! ([`lambda_protocol::PreampOffer::check`]). A target with a bad offer is
//! left out of the report and takes no value; a driver's is listed with
//! its fault ([`Preamps::driver_faults`]).
//!
//! **Gain, pad and high-pass** follow the show. A value counts as pushed
//! only when the device's report shows it (or the device's nearest offered
//! value); until then the host sends it again with a back-off from
//! [`CONFIRM_WAIT`] to [`MAX_BACKOFF`], and the report lists it as not
//! confirmed after [`CONFIRM_WAIT`]. When the wanted value changes while an
//! earlier one is not confirmed, the host sends the new value, also when
//! the device's report already shows it: a driver replaces the value that
//! waits with it. When several values change, the ones that lower the level
//! go first ([`lambda_model::LevelChange`]); the ones that raise it wait
//! until the device has confirmed those and, after a pad change, for the
//! offer's `pad_settle_ms`. A replacement is ordered as any change: its
//! level change counts against both the device's value and the value that
//! it replaces, so it raises if it raises against either, and a
//! replacement that raises waits as any raising change. A raising request
//! that waits in a driver while a lowering change must go first is
//! cancelled with the device's own value, which lowers or keeps the level.
//! A device that does not confirm keeps the raising change unsent.
//!
//! **Phantom power** changes a device only for an operator's own phantom
//! edit ([`Preamps::phantom_action`]) while this engine pushes the target
//! that the preamp had when the operator made the edit,
//! and for the re-push to a device that rebooted of the phantom state that
//! this engine had confirmed on it in this run. A reboot needs a boot
//! number from the device ([`PreampState::boot`]): a device without one
//! never gets phantom power again from the host. An action stays in force
//! for [`PHANTOM_WINDOW`] while it is not confirmed, and ends when the
//! backend voids what waits ([`PreampState::voided`]: a driver that
//! stopped), when the preamp moves or its link changes, and when this
//! engine stops pushing the target (an ownership or role change). An
//! action whose preamp is on another target by the time of the pass is
//! dropped, and the report gives the difference. Every other way the show's phantom power comes to differ from
//! the device's (a show load, a recall, an ownership change, a takeover, a
//! new target, a move, a route change, an engine start, a driver that
//! starts again) changes nothing: the report gives the difference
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
//! the device did not change its gain. An engine restart loses them. A
//! driver reports no step, so a driver target gets no compensation.
//!
//! **Driver targets.** A driver does not know where its audio arrives: the
//! engine inputs of a `PreampTarget::Driver` are the link of the show's
//! preamp on it, which [`Preamps::follow`] joins in.
//!
//! **Hostile reports.** Every report is checked against the target's
//! offer, and every number in it must be finite whatever the offer
//! offers; a report that is not finite or is outside the offer is dropped and
//! counted (`CompensationReport::rejected`, or the driver's `dropped`). A
//! driver's gain that is in range but not an offered value is kept, shown
//! as the box reports it, and counted as a fault of the driver
//! (`off_offer`).
//!
//! The backends are [`FakePreamps`], for tests and for the development
//! option `--fake-preamps N`, [`PhononDraft`], against the draft Phonon
//! schema ([`phonon_draft`]), and [`drivers::DriverBackend`], one for each
//! preamp driver package that runs. Core Audio is later work.

pub mod drivers;
mod fake;
mod package;
pub mod phonon_draft;
mod supervisor;

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use lambda_dsp::SampleRate;
use lambda_engine::runtime::{GainAt, InputGain};
use lambda_model::{
    IoChannel, LevelChange, Preamp, PreampId, PreampTarget, PreampValue, PreampValues,
};
use lambda_protocol::{BadOffer, CompensationReport, InputOffset, PreampOffer, PreampReport};

pub use drivers::Drivers;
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

/// The shortest time between two sends of one value when a driver says
/// that the first is over without effect: a driver that drops each request
/// at once does not get a flood.
pub const RESEND_FLOOR: Duration = Duration::from_millis(100);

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
    /// The engine inputs that it feeds now. A driver backend gives none:
    /// [`Preamps::follow`] joins in the show's link.
    pub inputs: Vec<IoChannel>,
    /// What it offers.
    pub offer: PreampOffer,
}

/// Who holds a target on its device: who may set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Holder {
    /// Nobody: any controller may set it (a fake, a local device or a
    /// driver's box), or no controller claimed it yet.
    #[default]
    Nobody,
    /// This controller's identity, which both engines of a protected pair
    /// share.
    Us,
    /// Another controller.
    Other,
}

/// The state of one target as its device reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreampState {
    /// The true values. `None`: the device does not answer.
    pub values: Option<PreampValues>,
    /// Who holds the target.
    pub holder: Holder,
    /// The device's boot number: a new one tells that it booted, so it is
    /// at its boot state. `None`: the device has none, and the host never
    /// switches its phantom power again by itself.
    pub boot: Option<u64>,
    /// The gain step that this report announces, if it is one.
    pub step: Option<GainStep>,
    /// True if the report is a restore: the owner's first gain after a
    /// boot. Its gain is the new compensation reference.
    pub restore: bool,
    /// True if the backend dropped every value that waited for the device
    /// (a driver that stopped): an operator's phantom action that waits
    /// ends, and each value counts as not sent.
    pub voided: bool,
    /// For a backend that numbers its requests: every request for this
    /// target with a number up to this one is over, as of the read of
    /// `values`. `None`: the report confirms no numbered request.
    pub done: Option<u64>,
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

/// A source of preamp targets: a fake device, Phonon over Tunnel (a
/// draft) or a preamp driver; Core Audio later. Control thread only.
pub trait PreampBackend: Send {
    /// Every target that the backend knows now, also those whose device is
    /// away.
    fn targets(&self) -> Vec<PreampInfo>;
    /// Asks the device of `target` for one value. The device answers with a
    /// state from [`PreampBackend::poll`] once the value is in effect, or
    /// not at all if the request was lost. Returns the request's number if
    /// the backend numbers its requests (rising); then only a report whose
    /// [`PreampState::done`] reaches it confirms the value.
    fn set(&mut self, target: &PreampTarget, value: PreampValue) -> Option<u64>;
    /// The state reports since the last call, in arrival order. A target
    /// may have more than one.
    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)>;
    /// The targets that this engine's pair owns now, and whether this
    /// engine is in control of its pair. Called before the values of a
    /// pass. A backend whose devices must be told who owns an input, or
    /// which engine may write, uses it; the others ignore it.
    fn set_owned(&mut self, _targets: &[PreampTarget], _in_control: bool) {}
    /// The targets that the show names now, of every backend. A backend
    /// that keeps targets the show does not need may forget them.
    fn set_named(&mut self, _targets: &[PreampTarget]) {}
    /// Voids any sets waiting in the backend without changing its role or
    /// owned targets (for example after a preamp link change).
    fn void_pending(&mut self) {}
    /// Device messages that the backend dropped: not in its schema, or out
    /// of range. A driver backend counts its own in its driver report.
    fn rejected(&self) -> u64 {
        0
    }
}

/// Which backend a slot of [`Preamps`] holds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackendKey {
    /// The fake device.
    Fake,
    /// The draft Phonon backend.
    PhononDraft,
    /// The preamp driver package of this name.
    Driver(String),
}

/// A value that this host sent and the device has not confirmed.
#[derive(Clone, Copy, Debug)]
struct Sent {
    value: PreampValue,
    /// The last send.
    at: Instant,
    /// Sends after the first.
    tries: u32,
    /// The number of the last send, if the backend numbers its requests.
    seq: Option<u64>,
    /// What it does to the level, against the device's value and the
    /// value that it replaced, when it was first sent.
    change: LevelChange,
}

/// The level change of `changes` together: it raises if one raises, else
/// it lowers if one lowers.
fn combined(changes: impl IntoIterator<Item = LevelChange>) -> LevelChange {
    changes
        .into_iter()
        .fold(LevelChange::Keeps, |all, change| match (all, change) {
            (LevelChange::Raises, _) | (_, LevelChange::Raises) => LevelChange::Raises,
            (LevelChange::Lowers, _) | (_, LevelChange::Lowers) => LevelChange::Lowers,
            _ => LevelChange::Keeps,
        })
}

/// True if the request `sent` is over in the report `state`, whose values
/// are `current`: its number is in the report's `done`, or, from a backend
/// that does not number, the report shows its value.
fn over(sent: &Sent, state: &PreampState, current: &PreampValues) -> bool {
    match sent.seq {
        Some(seq) => state.done.is_some_and(|done| done >= seq),
        None => shows(current, sent.value),
    }
}

/// What the host knows of one target's device.
#[derive(Debug, Default)]
struct Device {
    /// The last report.
    state: Option<PreampState>,
    /// The boot number of the last report with values and a boot number.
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
    /// When the device confirmed a pad change that this host sent: a
    /// raising change waits the offer's settle time from here.
    pad_confirmed: Option<Instant>,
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

/// One backend and what the host knows of its devices.
struct Slot {
    key: BackendKey,
    backend: Box<dyn PreampBackend>,
    devices: HashMap<PreampTarget, Device>,
    /// The targets that it listed at the last pass.
    known: Vec<PreampTarget>,
    /// True when a move or link change requires voiding queued writes in
    /// the backend even if its owned target list did not change.
    void_pending: bool,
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

/// The compensation state of the engine inputs, across backends.
#[derive(Default)]
struct Compensation {
    /// The offset of each engine input that has one, dB.
    offsets: BTreeMap<IoChannel, f32>,
    /// The target that fed each engine input at the last pass.
    sources: BTreeMap<IoChannel, PreampTarget>,
    /// Offset changes that wait for [`Preamps::take_gains`].
    changes: Vec<Offset>,
}

impl Compensation {
    /// Removes the offset of `input` and queues a clear. Returns true if it
    /// had one.
    fn clear(&mut self, input: IoChannel) -> bool {
        let had = self.offsets.remove(&input).is_some();
        if had {
            self.changes.push(Offset {
                input,
                db: 0.0,
                frame: None,
            });
        }
        had
    }

    /// Follows the routes: an engine input with another source than at the
    /// last pass has its offset cleared now. Returns those inputs.
    fn follow_routes<'a>(
        &mut self,
        targets: impl Iterator<Item = &'a PreampInfo>,
    ) -> Vec<IoChannel> {
        let mut sources = BTreeMap::new();
        for info in targets {
            for &input in &info.inputs {
                sources.entry(input).or_insert_with(|| info.target.clone());
            }
        }
        let mut moved = Vec::new();
        let old = std::mem::take(&mut self.sources);
        for (input, target) in &old {
            if sources.get(input) != Some(target) {
                self.clear(*input);
                moved.push(*input);
            }
        }
        self.sources = sources;
        moved
    }
}

/// The faults of one driver's targets that [`Preamps`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DriverFaults {
    /// Reports dropped: not finite, or outside the offer.
    pub dropped: u64,
    /// Gains in range that are not an offered value, since the host started.
    pub off_offer: u64,
    /// The inputs whose offer is refused, at the last pass.
    pub bad_offers: Vec<BadOffer>,
}

/// The counters of dropped and odd reports.
#[derive(Default)]
struct Counts {
    /// Reports of the built-in backends that this part dropped.
    rejected: u64,
    /// The faults of each driver's targets, by package name.
    drivers: BTreeMap<String, DriverFaults>,
}

impl Counts {
    /// Counts one dropped report of `target`.
    fn drop_report(&mut self, target: &PreampTarget) {
        match target {
            PreampTarget::Driver { driver, .. } => {
                self.drivers.entry(driver.clone()).or_default().dropped += 1;
            }
            PreampTarget::Tunnel { .. } | PreampTarget::Local { .. } => self.rejected += 1,
        }
    }
}

/// The control thread's preamp part.
#[derive(Default)]
pub struct Preamps {
    slots: Vec<Slot>,
    report: Vec<PreampReport>,
    compensation: Compensation,
    counts: Counts,
    /// Operators' phantom actions that wait for the next pass: the target
    /// of the preamp when the operator made the edit, and the value.
    actions: Vec<(PreampTarget, bool)>,
    /// The target and the link of each show preamp at the last pass, to
    /// see a move and a link change.
    placed: HashMap<PreampId, (PreampTarget, Vec<IoChannel>)>,
    /// Moves that wait for [`Preamps::take_moves`]: old and new target.
    moves: Vec<(PreampTarget, PreampTarget)>,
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

/// The value of the kind of `like` in `values`.
const fn value_of(values: &PreampValues, like: PreampValue) -> PreampValue {
    match like {
        PreampValue::Gain(_) => PreampValue::Gain(values.gain_db),
        PreampValue::Pad(_) => PreampValue::Pad(values.pad),
        PreampValue::HighPass(_) => PreampValue::HighPass(values.high_pass_hz),
        PreampValue::Phantom(_) => PreampValue::Phantom(values.phantom),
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
                hz.is_finite()
                    && (range.min_hz - HIGH_PASS_SLACK..=range.max_hz + HIGH_PASS_SLACK)
                        .contains(&hz)
            }
            (Some(_), None) => false,
        };
        // Every number is finite, also a gain that the offer cannot set.
        let gain_ok = if offer.gain.is_empty() {
            values.gain_db.is_finite()
        } else {
            gain(values.gain_db)
        };
        gain_ok && high_pass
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
    /// The part with `backends`, each under its key.
    pub fn new(backends: Vec<(BackendKey, Box<dyn PreampBackend>)>) -> Self {
        let mut part = Self::default();
        for (key, backend) in backends {
            part.add_backend(key, backend);
        }
        part
    }

    /// True if the part has a backend under `key`.
    pub fn has_backend(&self, key: &BackendKey) -> bool {
        self.slots.iter().any(|slot| slot.key == *key)
    }

    /// Adds `backend` under `key`, for one that starts later than the host
    /// (the Phonon draft starts with the Tunnel device; a driver when it is
    /// turned on). A backend under the same key is replaced: what it
    /// reported is forgotten, and the offsets stay. The other backends do
    /// not change.
    pub fn add_backend(&mut self, key: BackendKey, backend: Box<dyn PreampBackend>) {
        if let Some(index) = self.slots.iter().position(|slot| slot.key == key) {
            let old = self.slots.remove(index);
            (self.compensation.sources).retain(|_, target| !old.known.contains(target));
        }
        let slot = Slot {
            key,
            backend,
            devices: HashMap::new(),
            known: Vec::new(),
            void_pending: false,
        };
        let at = self.slots.partition_point(|other| other.key < slot.key);
        self.slots.insert(at, slot);
    }

    /// Removes the backend under `key`, and clears every offset of an
    /// engine input that one of its targets fed: nothing that it reported
    /// may change an engine input any more. The other backends, their
    /// device states and their offsets do not change. Returns true if it
    /// had one.
    pub fn remove_backend(&mut self, key: &BackendKey) -> bool {
        let Some(index) = self.slots.iter().position(|slot| slot.key == *key) else {
            return false;
        };
        let old = self.slots.remove(index);
        let inputs: Vec<IoChannel> = (self.compensation.sources.iter())
            .filter(|(_, target)| old.known.contains(target))
            .map(|(&input, _)| input)
            .collect();
        for input in inputs {
            self.compensation.sources.remove(&input);
            self.compensation.clear(input);
        }
        (self.report).retain(|report| !old.known.contains(&report.target));
        (self.actions).retain(|(target, _)| !old.known.contains(target));
        true
    }

    /// An operator's own phantom edit of the preamp that was on `target`
    /// when the operator made it: the show's phantom power is `on` now. The
    /// next pass switches the device if this engine pushes the target then
    /// and no preamp moved from or to it since; otherwise nothing changes,
    /// and the report gives the difference. The host passes only an action
    /// whose preamp is still on `target`.
    pub fn phantom_action(&mut self, target: PreampTarget, on: bool) {
        self.actions.push((target, on));
    }

    /// One pass at `now`: polls every backend, reads their targets with
    /// checked offers and the show's links, follows the route changes and
    /// the gain steps, pushes the values of `show` for each target in
    /// `owners` while `in_control`, and builds the report. Returns true if
    /// the report or an offset changed.
    pub fn follow(
        &mut self,
        show: &[Preamp],
        owners: &[PreampTarget],
        in_control: bool,
        now: Instant,
    ) -> bool {
        self.follow_moves(show);
        if self.slots.is_empty() {
            self.actions.clear();
            return false;
        }
        let pending = self.compensation.changes.len();
        for faults in self.counts.drivers.values_mut() {
            faults.bad_offers.clear();
        }
        let mut polled = Vec::with_capacity(self.slots.len());
        for slot in &mut self.slots {
            let reports = slot.backend.poll();
            let mut bad = Vec::new();
            let targets: Vec<PreampInfo> = (slot.backend.targets().into_iter())
                .filter_map(|mut info| {
                    if let Err(fault) = info.offer.check() {
                        if let PreampTarget::Driver {
                            driver,
                            device,
                            input,
                        } = &info.target
                        {
                            let faults = self.counts.drivers.entry(driver.clone()).or_default();
                            faults.bad_offers.push(BadOffer {
                                device: device.clone(),
                                input: *input,
                                fault,
                            });
                        }
                        bad.push(info.target);
                        return None;
                    }
                    if let PreampTarget::Driver { .. } = info.target {
                        info.inputs = (show.iter())
                            .find(|preamp| preamp.target == info.target)
                            .map(|preamp| preamp.link.clone())
                            .unwrap_or_default();
                    }
                    Some(info)
                })
                .collect();
            polled.push((reports, targets, bad));
        }
        let moved =
            (self.compensation).follow_routes(polled.iter().flat_map(|(_, targets, _)| targets));
        let actions = std::mem::take(&mut self.actions);
        let named: Vec<PreampTarget> = show.iter().map(|preamp| preamp.target.clone()).collect();
        let mut report = Vec::new();
        for (slot, (reports, targets, bad)) in self.slots.iter_mut().zip(polled) {
            follow_reports(
                slot,
                reports,
                &targets,
                &bad,
                owners,
                &moved,
                &mut self.compensation,
                &mut self.counts,
            );
            let holder = |devices: &HashMap<PreampTarget, Device>, target: &PreampTarget| {
                (devices.get(target).and_then(|device| device.state))
                    .map_or(Holder::Nobody, |state| state.holder)
            };
            let owned: Vec<PreampTarget> = (targets.iter())
                .filter(|info| {
                    owners.contains(&info.target)
                        && pair_owns(owners, &info.target, holder(&slot.devices, &info.target))
                })
                .map(|info| info.target.clone())
                .collect();
            // Before this pass's values: a driver voids what waits when it
            // learns a new role or owner list, or when a preamp moved or
            // changed its link.
            slot.backend.set_owned(&owned, in_control);
            if std::mem::take(&mut slot.void_pending) {
                slot.backend.void_pending();
            }
            slot.backend.set_named(&named);
            let pushed: &[PreampTarget] = if in_control { &owned } else { &[] };
            let mut wanted = push_show(slot, show, &targets, pushed, &actions, now);
            slot.known = targets.iter().map(|info| info.target.clone()).collect();
            report.extend(targets.into_iter().map(|info| {
                let (unconfirmed, phantom_differs) =
                    wanted.remove(&info.target).unwrap_or_default();
                PreampReport {
                    owner: pushed.contains(&info.target),
                    state: (slot.devices.get(&info.target))
                        .and_then(|device| device.state)
                        .and_then(|state| state.values),
                    target: info.target,
                    name: info.name,
                    inputs: info.inputs,
                    offer: info.offer,
                    unconfirmed,
                    phantom_differs,
                }
            }));
        }
        let changed = report != self.report || self.compensation.changes.len() != pending;
        self.report = report;
        changed
    }

    /// Notes each show preamp whose target changed or was removed since
    /// the last pass: a move or removal, by this engine's edit, the other
    /// engine's or an undo. A move, removal or link change ends the
    /// phantom actions of the affected targets, also one that waits for
    /// this pass, and marks their backend to void queued writes. Call
    /// this before [`Self::follow`] so ownership moves with the preamp
    /// before any values are pushed.
    pub fn follow_moves(&mut self, show: &[Preamp]) {
        let mut touched = Vec::new();
        for preamp in show {
            let Some((old, link)) = self.placed.get(&preamp.id) else {
                continue;
            };
            if *old != preamp.target {
                self.moves.push((old.clone(), preamp.target.clone()));
                touched.push(old.clone());
                touched.push(preamp.target.clone());
            } else if *link != preamp.link {
                touched.push(preamp.target.clone());
            }
        }
        for (id, (old, _)) in &self.placed {
            if !show.iter().any(|preamp| preamp.id == *id) {
                touched.push(old.clone());
            }
        }
        (self.actions).retain(|(target, _)| !touched.contains(target));
        for slot in &mut self.slots {
            for target in &touched {
                let owns_slot = match (&slot.key, target) {
                    (BackendKey::Driver(name), PreampTarget::Driver { driver, .. }) => {
                        name == driver
                    }
                    _ => slot.devices.contains_key(target) || slot.known.contains(target),
                };
                if owns_slot {
                    slot.void_pending = true;
                }
                if let Some(device) = slot.devices.get_mut(target) {
                    device.phantom = None;
                }
            }
        }
        let same = show.len() == self.placed.len()
            && show.iter().all(|preamp| {
                self.placed
                    .get(&preamp.id)
                    .is_some_and(|(target, link)| *target == preamp.target && *link == preamp.link)
            });
        if !same {
            self.placed = (show.iter())
                .map(|preamp| (preamp.id, (preamp.target.clone(), preamp.link.clone())))
                .collect();
        }
    }

    /// The preamp moves since the last call: the old target and the new
    /// one. The host moves its owner entries with them as one mapping
    /// ([`move_owners`]), so that each new target is owned where its
    /// preamp's old one was (plan decision 5).
    pub fn take_moves(&mut self) -> Vec<(PreampTarget, PreampTarget)> {
        std::mem::take(&mut self.moves)
    }

    /// The host report part of the last pass.
    pub fn report(&self) -> &[PreampReport] {
        &self.report
    }

    /// The faults of the targets of driver `name` that this part found.
    pub fn driver_faults(&self, name: &str) -> DriverFaults {
        self.counts.drivers.get(name).cloned().unwrap_or_default()
    }

    /// Sets the offset of `input` back to 0 over [`CLEAR_RAMP`]: the gain
    /// now is the new reference. Returns true if it had one.
    pub fn clear(&mut self, input: IoChannel) -> bool {
        self.compensation.clear(input)
    }

    /// Forgets every offset, for a new engine: its inputs start at unity.
    pub fn engine_started(&mut self) {
        self.compensation.offsets.clear();
        self.compensation.changes.clear();
    }

    /// The input gain records of the offset changes since the last call,
    /// in order, for an engine at `rate`.
    pub fn take_gains(&mut self, rate: SampleRate) -> Vec<InputGain> {
        let ramp = u32::try_from(CLEAR_RAMP.as_micros() * u128::from(rate.hz()) / 1_000_000)
            .unwrap_or(u32::MAX);
        (self.compensation.changes.drain(..))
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
    /// and no report of a built-in backend was dropped.
    pub fn compensation(&self, late: u64, late_frames: u64) -> Option<CompensationReport> {
        let offsets: Vec<InputOffset> = (self.compensation.offsets.iter())
            .map(|(&input, &db)| InputOffset { input, db })
            .collect();
        let rejected = self.counts.rejected
            + (self.slots.iter())
                .map(|slot| slot.backend.rejected())
                .sum::<u64>();
        (!offsets.is_empty() || late > 0 || rejected > 0).then_some(CompensationReport {
            offsets,
            late,
            late_frames,
            rejected,
        })
    }
}

/// Checks and keeps each report of one backend: a reboot or a restore
/// clears the offsets of the target's inputs, and a step of a target that
/// the pair does not own changes them. The inputs in `moved` got a new
/// source in this pass and take no step. A report of a target in `bad`
/// (its offer is refused) is ignored.
#[allow(
    clippy::too_many_arguments,
    reason = "the slot and the shared parts of one pass"
)]
fn follow_reports(
    slot: &mut Slot,
    reports: Vec<(PreampTarget, PreampState)>,
    targets: &[PreampInfo],
    bad: &[PreampTarget],
    owners: &[PreampTarget],
    moved: &[IoChannel],
    compensation: &mut Compensation,
    counts: &mut Counts,
) {
    for (target, state) in reports {
        let Some(info) = targets.iter().find(|info| info.target == target) else {
            if !bad.contains(&target) {
                counts.drop_report(&target);
            }
            continue;
        };
        if !plausible(&state, &info.offer) {
            counts.drop_report(&target);
            continue;
        }
        if let (PreampTarget::Driver { driver, .. }, Some(values)) = (&target, state.values)
            && !info.offer.gain.is_empty()
            && !(info.offer.gain_steps().iter()).any(|db| (db - values.gain_db).abs() < GAIN_SLACK)
        {
            counts.drivers.entry(driver.clone()).or_default().off_offer += 1;
        }
        let device = slot.devices.entry(target.clone()).or_default();
        if state.voided {
            device.sent = [None; 4];
            device.phantom = None;
        }
        if state.values.is_some()
            && let Some(boot) = state.boot
        {
            if device.boot.is_some_and(|old| old != boot) {
                device.rebooted = true;
                device.sent = [None; 4];
                device.phantom = None;
            }
            device.boot = Some(boot);
        }
        let fed = info.inputs.iter().filter(|input| !moved.contains(input));
        if device.rebooted || state.restore {
            for &input in fed.clone() {
                compensation.clear(input);
            }
        }
        if let Some(step) = state.step
            && !pair_owns(owners, &target, state.holder)
            && let Some((min, max)) = gain_range(&info.offer)
        {
            let span = max - min;
            for &input in fed {
                let old = compensation.offsets.get(&input).copied().unwrap_or(0.0);
                let db = (old + step.old_db - step.new_db).clamp(-span, span);
                // Rounded to 0.01 dB, so steps that cancel give 0.
                let db = (db * 100.0).round() / 100.0;
                if db == 0.0 {
                    compensation.offsets.remove(&input);
                } else {
                    compensation.offsets.insert(input, db);
                }
                compensation.changes.push(Offset {
                    input,
                    db,
                    frame: Some(step.frame),
                });
            }
        }
        device.state = Some(state);
    }
}

/// The owner entries after the preamp moves `moves` (old target, new
/// target) of one pass, applied at once: ownership follows each preamp. A
/// target that a moved preamp left is no longer owned unless an owned
/// preamp moved onto it; a target that a moved preamp reached is owned if
/// and only if that preamp's old target was. Other entries stay.
pub fn move_owners(
    owners: &[PreampTarget],
    moves: &[(PreampTarget, PreampTarget)],
) -> Vec<PreampTarget> {
    let left = |target: &PreampTarget| moves.iter().any(|(old, _)| old == target);
    let reached = |target: &PreampTarget| moves.iter().any(|(_, new)| new == target);
    let mut after: Vec<PreampTarget> = (owners.iter())
        .filter(|target| !left(target) && !reached(target))
        .cloned()
        .collect();
    for (old, new) in moves {
        if owners.contains(old) && !after.contains(new) {
            after.push(new.clone());
        }
    }
    after
}

/// What the host does for one driver route: the show edits that add or
/// relink the target's preamp (none if the show already has it), and the
/// engine input that the route gives.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteAction {
    /// The box input.
    pub target: PreampTarget,
    /// The engine input that carries it.
    pub input: IoChannel,
    /// The edits, in one transaction.
    pub edits: Vec<lambda_model::Edit>,
    /// True if the host owns the target once the edits commit. False for a
    /// route that is not linked.
    pub own: bool,
}

/// The actions for the driver routes that are new or changed since
/// `applied`: each target gets a preamp linked to the engine input that its
/// route gives, and the host then owns it. A route counts only while its
/// device is the show's clock device; the device channel is then the engine
/// input. A new preamp takes the box's true values, so nothing moves; a
/// target whose values are not known yet waits. A target whose engine input
/// another preamp links is left as it is, with a line in the log.
pub fn plan_routes<S: std::hash::BuildHasher>(
    show: &lambda_model::Show,
    reports: &[PreampReport],
    routes: &[(PreampTarget, lambda_preamp_driver::Route)],
    applied: &HashMap<PreampTarget, IoChannel, S>,
) -> Vec<RouteAction> {
    let lambda_model::ClockSource::Local(clock) = &show.clock else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    for (target, route) in routes {
        if route.device != *clock {
            continue;
        }
        let input = IoChannel(route.channel);
        if applied.get(target) == Some(&input) {
            continue;
        }
        let taken = (show.preamps.iter())
            .find(|other| other.target != *target && other.link.contains(&input));
        if let Some(other) = taken {
            eprintln!(
                "the route of {target:?} is not linked: engine input {} is linked to {:?}",
                input.0, other.target
            );
            actions.push(RouteAction {
                target: target.clone(),
                input,
                edits: Vec::new(),
                own: false,
            });
            continue;
        }
        let edits = match show.preamp_for(target) {
            Some(preamp) if preamp.link == [input] => Vec::new(),
            Some(preamp) => vec![lambda_model::Edit::SetPreampLink {
                preamp: preamp.id,
                link: vec![input],
            }],
            None => {
                let report = reports.iter().find(|report| report.target == *target);
                let Some(values) = report.and_then(|report| report.state) else {
                    continue;
                };
                vec![lambda_model::Edit::AddPreamp(Preamp {
                    id: PreampId::generate(),
                    target: target.clone(),
                    values,
                    link: vec![input],
                })]
            }
        };
        actions.push(RouteAction {
            target: target.clone(),
            input,
            edits,
            own: true,
        });
    }
    actions
}

/// Pushes the show's values of each target of one backend in `pushed`
/// (this engine is in control and owns it), with the operators' phantom
/// actions of this pass. Every other target forgets what was pushed.
/// Returns the report's unconfirmed values and phantom difference of each
/// pushed target.
fn push_show(
    slot: &mut Slot,
    show: &[Preamp],
    targets: &[PreampInfo],
    pushed: &[PreampTarget],
    actions: &[(PreampTarget, bool)],
    now: Instant,
) -> HashMap<PreampTarget, (Vec<PreampValue>, Option<bool>)> {
    let mut wanted = HashMap::new();
    let backend = slot.backend.as_mut();
    for preamp in show {
        let Some(info) = targets.iter().find(|info| info.target == preamp.target) else {
            continue;
        };
        let device = slot.devices.entry(preamp.target.clone()).or_default();
        if !pushed.contains(&preamp.target) {
            device.forget_push();
            continue;
        }
        let rebooted = std::mem::take(&mut device.rebooted);
        let Some(state) = device.state else {
            continue;
        };
        let Some(current) = state.values else {
            continue;
        };
        let show_values = preamp.values;
        if let Some(&(_, on)) = actions.iter().rev().find(|(t, _)| *t == preamp.target) {
            device.phantom = Some((on, now));
        }
        if rebooted && show_values.phantom && device.confirmed == Some(true) {
            device.phantom = Some((true, now));
        }
        follow_phantom(device, &state, current, show_values.phantom, now);
        let report = push(
            backend,
            device,
            info,
            &preamp.target,
            show_values,
            &state,
            now,
        );
        wanted.insert(preamp.target.clone(), report);
    }
    // A target that the show does not name keeps nothing of a push: a
    // preamp that comes back to the show (an undo, a show load) must not
    // find a reboot or a phantom state to restore.
    for (target, device) in &mut slot.devices {
        if !show.iter().any(|preamp| preamp.target == *target) {
            device.forget_push();
        }
    }
    wanted
}

/// Follows the phantom action of one pushed target with the report
/// `state`: it ends when the device confirms it (by the rule of the
/// module docs), when the show's phantom power is no longer its value, or
/// after [`PHANTOM_WINDOW`]. The phantom power that this engine confirmed
/// is noted only while no phantom request is open.
fn follow_phantom(
    device: &mut Device,
    state: &PreampState,
    current: PreampValues,
    show_phantom: bool,
    now: Instant,
) {
    let slot = kind(PreampValue::Phantom(false));
    let wanted = device.phantom.map(|(on, _)| PreampValue::Phantom(on));
    if let Some(sent) = device.sent[slot]
        && over(&sent, state, &current)
        && (Some(sent.value) != wanted || shows(&current, sent.value))
    {
        // Over: confirmed, or a value that is no longer wanted. One that is
        // over without effect stays, to be sent again at once.
        device.sent[slot] = None;
    }
    if let Some((on, since)) = device.phantom {
        let confirmed = device.sent[slot].is_none() && current.phantom == on;
        if confirmed || on != show_phantom || now.saturating_duration_since(since) >= PHANTOM_WINDOW
        {
            device.phantom = None;
            device.sent[slot] = None;
        }
    }
    if device.sent[slot].is_none() && current.phantom == show_phantom {
        device.confirmed = Some(current.phantom);
    }
}

/// One value of a target that the device does not have yet for sure.
struct Open {
    value: PreampValue,
    /// Against the device's value and a request that it replaces.
    level: LevelChange,
    /// The request of its kind is over without effect: send it again now.
    again: bool,
}

/// The show's gain, pad and high-pass of one target that the device has
/// not confirmed, after the device's report `state` (values `current`): a
/// request that is over leaves its slot (one over without effect stays,
/// to be sent again at once), and a pad that landed starts the settle
/// time.
fn open_levels(
    device: &mut Device,
    offer: &PreampOffer,
    show: PreampValues,
    state: &PreampState,
    current: PreampValues,
    now: Instant,
) -> Vec<Open> {
    let levels = [
        (!offer.gain.is_empty()).then(|| PreampValue::Gain(offer.nearest_gain(show.gain_db))),
        offer.pad.then_some(PreampValue::Pad(show.pad)),
        Some(PreampValue::HighPass(
            offer.nearest_high_pass(show.high_pass_hz),
        )),
    ];
    let mut open = Vec::new();
    for want in levels.into_iter().flatten() {
        let slot = kind(want);
        let mut again = false;
        if let Some(sent) = device.sent[slot]
            && over(&sent, state, &current)
        {
            let landed = shows(&current, sent.value);
            if landed && matches!(sent.value, PreampValue::Pad(_)) {
                device.pad_confirmed = Some(now);
            }
            if sent.value == want && !landed {
                again = true;
            } else {
                device.sent[slot] = None;
            }
        }
        let level = match device.sent[slot] {
            // Nothing open: the device's value is the value.
            None if shows(&current, want) => continue,
            None => want.level_change(&current),
            Some(sent) if sent.value == want => sent.change,
            // The wanted value changed while a request is open: it counts
            // against the device's value and against the open one, which
            // may still land.
            Some(sent) => combined([
                want.level_change(&current),
                want.level_change(&current.with(sent.value)),
            ]),
        };
        open.push(Open {
            value: want,
            level,
            again,
        });
    }
    open
}

/// Pushes the values of one target that this engine pushes, at `now`: the
/// show's gain, pad and high-pass, with the changes that lower the level
/// before those that raise it, and the phantom power of an action. `state`
/// is the device's last report. Returns the report's unconfirmed values
/// and phantom difference.
fn push(
    backend: &mut dyn PreampBackend,
    device: &mut Device,
    info: &PreampInfo,
    target: &PreampTarget,
    show: PreampValues,
    state: &PreampState,
    now: Instant,
) -> (Vec<PreampValue>, Option<bool>) {
    let offer = &info.offer;
    let Some(current) = state.values else {
        return (Vec::new(), None);
    };
    let open = open_levels(device, offer, show, state, current, now);
    let settle = Duration::from_millis(u64::from(offer.pad_settle_ms));
    let settling = device
        .pad_confirmed
        .is_some_and(|at| now.saturating_duration_since(at) < settle);
    // A lowering change to send, or a lowering request that is open in the
    // device, also one whose value is no longer wanted: it may still land.
    let lowers = open.iter().any(|c| c.level == LevelChange::Lowers)
        || (device.sent[..3].iter())
            .any(|sent| sent.is_some_and(|s| s.change == LevelChange::Lowers));
    let mut sends = Vec::new();
    for c in &open {
        if c.level == LevelChange::Raises && (lowers || settling) {
            // A raising request that is open in a driver must not reach the
            // device first: the device's own value replaces it, which
            // lowers or keeps the level.
            if let Some(sent) = device.sent[kind(c.value)]
                && sent.change == LevelChange::Raises
            {
                let back = value_of(&current, c.value);
                let seq = backend.set(target, back);
                device.sent[kind(c.value)] = Some(Sent {
                    value: back,
                    at: now,
                    tries: 0,
                    seq,
                    change: LevelChange::Lowers,
                });
            }
        } else {
            sends.push(c);
        }
    }
    for c in sends {
        send(backend, device, target, c.value, c.level, c.again, now);
    }
    // A device without phantom power gets no phantom set.
    let phantom = (device.phantom)
        .filter(|_| offer.phantom)
        .map(|(on, _)| PreampValue::Phantom(on));
    if let Some(value) = phantom {
        let again = device.sent[kind(value)]
            .is_some_and(|sent| sent.value == value && over(&sent, state, &current));
        // Phantom on waits until gain, pad and high-pass are confirmed.
        if value == PreampValue::Phantom(false) || open.is_empty() {
            send(
                backend,
                device,
                target,
                value,
                LevelChange::Keeps,
                again,
                now,
            );
        }
    }
    let waiting: Vec<PreampValue> = (open.iter().map(|c| c.value)).chain(phantom).collect();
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

/// Sends `value` unless the same value waits for its back-off; `again`
/// (the device said that it is over without effect) shortens the back-off
/// to [`RESEND_FLOOR`]. `change` is its level change, kept with a first
/// send.
fn send(
    backend: &mut dyn PreampBackend,
    device: &mut Device,
    target: &PreampTarget,
    value: PreampValue,
    change: LevelChange,
    again: bool,
    now: Instant,
) {
    let slot = &mut device.sent[kind(value)];
    let (tries, change) = match *slot {
        Some(sent) if sent.value == value => {
            let backoff = if again {
                RESEND_FLOOR
            } else {
                CONFIRM_WAIT
                    .saturating_mul(1 << sent.tries.min(8))
                    .min(MAX_BACKOFF)
            };
            if now.saturating_duration_since(sent.at) < backoff {
                return;
            }
            (sent.tries.saturating_add(1), sent.change)
        }
        _ => (0, change),
    };
    let seq = backend.set(target, value);
    *slot = Some(Sent {
        value,
        at: now,
        tries,
        seq,
        change,
    });
}

#[cfg(test)]
mod tests;
