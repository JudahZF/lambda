//! A fake preamp device for tests and development: N preamps on the
//! first N engine inputs, with Phonon's ranges (Phonon 16·8 spec,
//! section 07) and switches that a test flips.
//!
//! Its media time is the engine input frame count: a gain step at media
//! time T is a step at engine input frame T.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use lambda_model::{IoChannel, PreampTarget, PreampValue, PreampValues};
use lambda_protocol::{GainSpan, HighPassRange, PreampOffer};

use super::{GainStep, Holder, PreampBackend, PreampInfo, PreampState};

/// The device UID of the fake preamps' targets.
pub const FAKE_DEVICE: &str = "lambda-fake-preamps";

/// Phonon's phantom power ramp.
const PHANTOM_RAMP: Duration = Duration::from_millis(500);

/// The fake device. Clones share it: the host holds one as its backend
/// and a test holds another to flip the switches and read what the device
/// received.
#[derive(Clone)]
pub struct FakePreamps(Arc<Mutex<Device>>);

/// A value that the device took and applies at `due`.
#[derive(Clone, Copy, Debug)]
struct Due {
    index: u16,
    value: PreampValue,
    at: Instant,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a test switch of its own"
)]
struct Device {
    /// The values of each preamp, as the device holds them.
    values: Vec<PreampValues>,
    /// The phantom ramp time.
    ramp: Duration,
    /// How long after its set a gain applies; pad and high-pass apply at
    /// once.
    gain_lead: Duration,
    /// Values that wait for their time: a phantom ramp or a gain lead.
    waiting: Vec<Due>,
    /// The boot number: one more at each boot.
    boot: u64,
    online: bool,
    /// True while another controller holds every preamp.
    taken: bool,
    /// True while the device refuses every value.
    refusing: bool,
    /// True while every set is lost on the way.
    losing: bool,
    /// Every value that the device received, in order.
    received: Vec<(u16, PreampValue)>,
    /// The values of a preamp after each change that the device applied.
    applied: Vec<(u16, PreampValues)>,
    /// State reports that wait for a poll.
    reports: Vec<u16>,
    /// Gain step reports that wait for a poll, in order.
    steps: Vec<(u16, GainStep)>,
}

/// The offer of a Phonon input: gain 5.6 dB, then 13.6 to 68.6 dB in
/// 1 dB steps; a pad; phantom power; a high-pass filter of 20 to 400 Hz.
pub(super) fn phonon_offer() -> PreampOffer {
    PreampOffer {
        gain: vec![
            GainSpan {
                min: 5.6,
                max: 5.6,
                step: 0.0,
            },
            GainSpan {
                min: 13.6,
                max: 68.6,
                step: 1.0,
            },
        ],
        pad: true,
        phantom: true,
        high_pass: Some(HighPassRange {
            min_hz: 20.0,
            max_hz: 400.0,
        }),
        pad_settle_ms: 0,
    }
}

/// Phonon's boot state: phantom off, pad in, minimum gain.
fn boot() -> PreampValues {
    PreampValues {
        gain_db: 5.6,
        pad: true,
        phantom: false,
        high_pass_hz: None,
    }
}

/// The fake target of preamp `index`.
pub fn fake_target(index: u16) -> PreampTarget {
    PreampTarget::Local {
        device: FAKE_DEVICE.into(),
        input: index,
    }
}

impl FakePreamps {
    /// `count` preamps at their boot state, online. Phantom power changes
    /// after Phonon's ramp of 0.5 s.
    pub fn new(count: u16) -> Self {
        Self::with_ramp(count, PHANTOM_RAMP)
    }

    /// [`FakePreamps::new`] with another phantom ramp time.
    pub fn with_ramp(count: u16, ramp: Duration) -> Self {
        Self(Arc::new(Mutex::new(Device {
            values: vec![boot(); usize::from(count)],
            ramp,
            gain_lead: Duration::ZERO,
            waiting: Vec::new(),
            boot: 1,
            online: true,
            taken: false,
            refusing: false,
            losing: false,
            received: Vec::new(),
            applied: Vec::new(),
            reports: (0..count).collect(),
            steps: Vec::new(),
        })))
    }

    fn device(&self) -> std::sync::MutexGuard<'_, Device> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cuts the control link to the device, or brings it back. The device
    /// keeps running at its values: it reads offline while the link is
    /// down, and every set is lost.
    pub fn set_online(&self, online: bool) {
        let mut device = self.device();
        device.online = online;
        device.report_all();
    }

    /// A power cycle: the device boots at its boot state with a new boot
    /// number and forgets the values that wait.
    pub fn reboot(&self) {
        let mut device = self.device();
        device.values.fill(boot());
        device.waiting.clear();
        device.boot += 1;
        device.report_all();
    }

    /// Lets another controller hold every preamp, or not. While it does,
    /// the device ignores this controller's values.
    pub fn set_taken(&self, taken: bool) {
        let mut device = self.device();
        device.taken = taken;
        device.report_all();
    }

    /// Makes the device refuse every value, or take them again. A refused
    /// value leaves the device as it was; it reports its true state.
    pub fn set_refusing(&self, refusing: bool) {
        self.device().refusing = refusing;
    }

    /// Makes every set get lost on the way, or arrive again. A lost set
    /// does not reach the device: it neither applies nor reports it.
    pub fn set_losing(&self, losing: bool) {
        self.device().losing = losing;
    }

    /// Makes a gain apply `lead` after its set, as a device that schedules
    /// a gain step at a media time ahead does. Pad and high-pass still
    /// apply at once.
    pub fn set_gain_lead(&self, lead: Duration) {
        self.device().gain_lead = lead;
    }

    /// Lets another controller step the gain of preamp `index` by `db` at
    /// media time `time`: engine input frame `time`. The device reports
    /// the step. Nothing happens while it is offline.
    pub fn step_gain(&self, index: u16, db: f32, time: u64) {
        let mut device = self.device();
        let slot = usize::from(index);
        if !device.online || slot >= device.values.len() {
            return;
        }
        let old_db = device.values[slot].gain_db;
        let new_db = old_db + db;
        device.values[slot].gain_db = new_db;
        device.steps.push((
            index,
            GainStep {
                old_db,
                new_db,
                frame: time,
            },
        ));
    }

    /// Every value that the device received, by preamp index, in order.
    pub fn received(&self) -> Vec<(u16, PreampValue)> {
        self.device().received.clone()
    }

    /// The values of each preamp after each change that the device
    /// applied, in order.
    pub fn applied(&self) -> Vec<(u16, PreampValues)> {
        self.device().applied.clone()
    }

    /// The values that preamp `index` holds now.
    pub fn values(&self, index: u16) -> Option<PreampValues> {
        self.device().values.get(usize::from(index)).copied()
    }
}

impl Device {
    fn report_all(&mut self) {
        self.reports = (0..self.count()).collect();
    }

    fn count(&self) -> u16 {
        u16::try_from(self.values.len()).unwrap_or(u16::MAX)
    }

    fn state(&self, index: u16) -> PreampState {
        PreampState {
            values: self
                .online
                .then(|| self.values.get(usize::from(index)).copied())
                .flatten(),
            holder: if self.taken {
                Holder::Other
            } else {
                Holder::Nobody
            },
            boot: Some(self.boot),
            ..PreampState::default()
        }
    }

    /// Applies `value` to preamp `index`, clamped to the offer, and queues
    /// its report.
    fn apply(&mut self, index: u16, value: PreampValue) {
        let offer = phonon_offer();
        let Some(values) = self.values.get_mut(usize::from(index)) else {
            return;
        };
        match value {
            PreampValue::Gain(db) => values.gain_db = offer.nearest_gain(db),
            PreampValue::Pad(on) => values.pad = on,
            PreampValue::HighPass(hz) => values.high_pass_hz = offer.nearest_high_pass(hz),
            PreampValue::Phantom(on) => values.phantom = on,
        }
        let values = *values;
        self.applied.push((index, values));
        self.reports.push(index);
    }
}

impl fmt::Debug for FakePreamps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FakePreamps")
            .field(&self.device().count())
            .finish()
    }
}

impl PartialEq for FakePreamps {
    /// Two handles are equal if they share one device.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FakePreamps {}

impl PreampBackend for FakePreamps {
    fn targets(&self) -> Vec<PreampInfo> {
        (0..self.device().count())
            .map(|index| PreampInfo {
                target: fake_target(index),
                name: format!("Fake preamp {}", index + 1),
                inputs: vec![IoChannel(index)],
                offer: phonon_offer(),
            })
            .collect()
    }

    fn set(&mut self, target: &PreampTarget, value: PreampValue) -> Option<u64> {
        let PreampTarget::Local { device: uid, input } = target else {
            return None;
        };
        let mut device = self.device();
        if uid != FAKE_DEVICE || usize::from(*input) >= device.values.len() {
            return None;
        }
        if !device.online || device.losing {
            return None;
        }
        device.received.push((*input, value));
        if device.taken {
            return None;
        }
        if device.refusing {
            device.reports.push(*input);
            return None;
        }
        let wait = match value {
            PreampValue::Phantom(_) => device.ramp,
            PreampValue::Gain(_) => device.gain_lead,
            PreampValue::Pad(_) | PreampValue::HighPass(_) => Duration::ZERO,
        };
        if wait.is_zero() {
            device.apply(*input, value);
        } else {
            device.waiting.push(Due {
                index: *input,
                value,
                at: Instant::now() + wait,
            });
        }
        None
    }

    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)> {
        let mut device = self.device();
        let now = Instant::now();
        let (due, waiting): (Vec<Due>, Vec<Due>) = std::mem::take(&mut device.waiting)
            .into_iter()
            .partition(|value| value.at <= now);
        device.waiting = waiting;
        for value in due {
            device.apply(value.index, value.value);
        }
        let mut reports = std::mem::take(&mut device.reports);
        reports.dedup();
        let mut states: Vec<_> = reports
            .into_iter()
            .map(|index| (fake_target(index), device.state(index)))
            .collect();
        for (index, step) in std::mem::take(&mut device.steps) {
            let mut state = device.state(index);
            state.step = Some(step);
            states.push((fake_target(index), state));
        }
        states
    }
}
