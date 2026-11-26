//! Meter ballistics: sample peak with a 1.5 s hold and a 20 dB/s fall
//! (PC engine plan, open question 4).
//!
//! The engine sends the peak since its last frame, about 30 times per
//! second. A [`Peak`] keeps an anchor (value and time) and computes the
//! falling reading when the UI draws, so the UI needs no per-frame update.
//! [`FxLevels`] holds the detail meters of one FX instance: peaks before
//! and after it, and the latest meter values of its kind.
//!
//! A meter clips when a peak reaches [`CLIP_DB`]. The levels keep the UI
//! time of the latest over; [`Clips`] keeps when the operator cleared each
//! latch. A meter is latched while its latest over is after its latest
//! clear, so the latch sees every frame, on every screen.

use std::collections::HashMap;

use lambda_model::{IoChannel, StripRef};
use lambda_protocol::{FxMeters, StripMeters};

/// How fast a reading falls, in dB per second.
pub const FALL_DB_PER_S: f32 = 20.0;
/// How long the held peak stays before it falls, in seconds.
pub const HOLD_S: f64 = 1.5;
/// The lowest level that a meter shows, in dBFS.
pub const FLOOR_DB: f32 = -60.0;
/// How long a meter value of an FX kind stays valid with no new frame, in
/// seconds: past it, a view shows no value.
pub const STALE_S: f64 = 0.5;
/// A sample peak at or above this level sets the clip latch, in dBFS.
pub const CLIP_DB: f32 = -0.1;
/// A held peak at or above this level lights the top segment of a meter
/// in the warn colour, in dBFS.
pub const LAMP_DB: f32 = -3.0;

/// One falling reading with a held peak. Times are UI seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    level_db: f32,
    level_at: f64,
    held_db: f32,
    held_at: f64,
}

impl Default for Peak {
    fn default() -> Self {
        Self {
            level_db: f32::NEG_INFINITY,
            level_at: 0.0,
            held_db: f32::NEG_INFINITY,
            held_at: 0.0,
        }
    }
}

/// `db` after falling for `seconds`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "meter times are short; f32 precision is enough"
)]
fn fall(db: f32, seconds: f64) -> f32 {
    db - FALL_DB_PER_S * seconds.max(0.0) as f32
}

impl Peak {
    /// Takes a new peak at time `now`. A peak above the falling reading
    /// becomes the new reading; the same holds for the held peak.
    pub fn update(&mut self, db: f32, now: f64) {
        if db >= self.level(now) {
            self.level_db = db;
            self.level_at = now;
        }
        if db >= self.held(now) {
            self.held_db = db;
            self.held_at = now;
        }
    }

    /// The falling reading at `now`, in dB.
    pub fn level(&self, now: f64) -> f32 {
        fall(self.level_db, now - self.level_at)
    }

    /// The held peak at `now`, in dB: steady for [`HOLD_S`], then falling.
    pub fn held(&self, now: f64) -> f32 {
        fall(self.held_db, now - self.held_at - HOLD_S)
    }

    /// True while the held peak is within 3 dB of full scale
    /// ([`LAMP_DB`]): the top segment of the meter lights in warn.
    pub fn lamp(&self, now: f64) -> bool {
        self.held(now) >= LAMP_DB
    }
}

/// The readings of one strip, one [`Peak`] per audio channel at each tap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StripLevels {
    /// The input tap.
    pub input: Vec<Peak>,
    /// The pre-fader tap.
    pub pre_fader: Vec<Peak>,
    /// The post-fader tap.
    pub post_fader: Vec<Peak>,
    /// The UI time of the latest frame with a peak at or above [`CLIP_DB`]
    /// at any tap.
    pub over_at: Option<f64>,
    /// The automix gain reduction in positive dB, while the strip is a
    /// member of an automix group that the engine runs.
    pub automix: Option<Peak>,
    /// True if the latest frame says the strip was open in its automix
    /// group.
    pub automix_open: bool,
}

impl StripLevels {
    /// Takes one meter frame of this strip at time `now`.
    pub fn update(&mut self, meters: &StripMeters, now: f64) {
        for (peaks, values) in [
            (&mut self.input, &meters.input),
            (&mut self.pre_fader, &meters.pre_fader),
            (&mut self.post_fader, &meters.post_fader),
        ] {
            peaks.resize(values.len(), Peak::default());
            for (peak, value) in peaks.iter_mut().zip(values) {
                peak.update(*value, now);
            }
            if values.iter().any(|db| *db >= CLIP_DB) {
                self.over_at = Some(now);
            }
        }
        match meters.automix {
            Some(db) => self.automix.get_or_insert_default().update(db, now),
            None => self.automix = None,
        }
        self.automix_open = meters.automix_open;
    }
}

/// The readings of one meter that is not a strip's: the cue bus (left and
/// right) or one output channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Levels {
    /// One reading per audio channel.
    pub peaks: Vec<Peak>,
    /// The UI time of the latest frame with a peak at or above
    /// [`CLIP_DB`].
    pub over_at: Option<f64>,
}

impl Levels {
    /// Takes the peaks of one frame at time `now`.
    pub fn update(&mut self, values: &[f32], now: f64) {
        self.peaks.resize(values.len(), Peak::default());
        for (peak, value) in self.peaks.iter_mut().zip(values) {
            peak.update(*value, now);
        }
        if values.iter().any(|db| *db >= CLIP_DB) {
            self.over_at = Some(now);
        }
    }
}

/// A meter that has a clip latch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeterId {
    /// A strip: any of its taps.
    Strip(StripRef),
    /// One I/O output channel.
    Output(IoChannel),
    /// The cue bus.
    Cue,
}

/// When the operator cleared the clip latches. UI state: each client has
/// its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clips {
    /// The UI time of the latest "Clear clips".
    all: Option<f64>,
    /// The UI time of the latest clear of one meter, since "Clear clips".
    one: HashMap<MeterId, f64>,
}

impl Clips {
    /// True if `meter`, whose latest over came at `over_at`, is latched:
    /// the over came after the latest clear of the meter.
    pub fn latched(&self, meter: MeterId, over_at: Option<f64>) -> bool {
        let cleared = self.one.get(&meter).copied().or(self.all);
        over_at.is_some_and(|over| cleared.is_none_or(|cleared| over > cleared))
    }

    /// Clears the latch of `meter` at time `now`.
    pub fn clear(&mut self, meter: MeterId, now: f64) {
        self.one.insert(meter, now);
    }

    /// Clears every latch at time `now`.
    pub fn clear_all(&mut self, now: f64) {
        self.all = Some(now);
        self.one.clear();
    }
}

/// The detail meters of one FX instance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FxLevels {
    /// One reading per channel before the insert.
    pub input: Vec<Peak>,
    /// One reading per channel after the insert.
    pub output: Vec<Peak>,
    /// The latest value of each meter of the kind: its ID, the value and
    /// the UI time when it came.
    values: Vec<(u16, f32, f64)>,
}

impl FxLevels {
    /// Takes one frame of this instance at time `now`. A value that the
    /// frame leaves out keeps its last reading.
    pub fn update(&mut self, meters: &FxMeters, now: f64) {
        for (peaks, values) in [
            (&mut self.input, &meters.input),
            (&mut self.output, &meters.output),
        ] {
            peaks.resize(values.len(), Peak::default());
            for (peak, value) in peaks.iter_mut().zip(values) {
                peak.update(*value, now);
            }
        }
        for meter in &meters.values {
            match self.values.iter_mut().find(|(id, ..)| *id == meter.id) {
                Some(slot) => *slot = (meter.id, meter.value, now),
                None => self.values.push((meter.id, meter.value, now)),
            }
        }
    }

    /// The latest value of meter `id`, unless it is older than
    /// [`STALE_S`] at `now`.
    pub fn value(&self, id: u16, now: f64) -> Option<f32> {
        self.values
            .iter()
            .find(|(meter, ..)| *meter == id)
            .filter(|(.., at)| now - at <= STALE_S)
            .map(|(_, value, _)| *value)
    }
}

/// The fraction of a meter that `db` fills: 0 at [`FLOOR_DB`], 1 at 0 dBFS.
pub fn fraction(db: f32) -> f32 {
    if db.is_nan() {
        return 0.0;
    }
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these values are exact in f32")]
mod tests {
    use super::*;

    /// The plan's ballistics: the reading falls at 20 dB/s at once; the held
    /// peak stays for 1.5 s, then falls at the same rate. A louder peak
    /// takes over at once.
    #[test]
    fn peak_falls_and_holds_as_specified() {
        let mut peak = Peak::default();
        peak.update(-6.0, 10.0);
        assert_eq!(peak.level(10.5), -16.0);
        assert_eq!(peak.held(11.0), -6.0);
        assert_eq!(peak.held(12.0), -16.0);
        peak.update(-20.0, 10.5);
        assert_eq!(peak.level(10.5), -16.0, "a quieter peak does not pull down");
        peak.update(-3.0, 11.0);
        assert_eq!((peak.level(11.0), peak.held(11.0)), (-3.0, -3.0));
    }

    /// The lamp lights within 3 dB of full scale, not below, and goes out
    /// when the held peak falls.
    #[test]
    fn lamp_lights_within_three_db_of_full_scale() {
        let mut peak = Peak::default();
        peak.update(-3.1, 1.0);
        assert!(!peak.lamp(1.0), "3.1 dB down");
        peak.update(LAMP_DB, 1.0);
        assert!(peak.lamp(1.0) && peak.lamp(1.0 + HOLD_S), "held");
        assert!(!peak.lamp(1.0 + HOLD_S + 0.1), "fallen 2 dB below");
    }

    fn strip_frame(post_fader: f32) -> StripMeters {
        StripMeters {
            strip: StripRef::Bus(lambda_model::BusId(uuid::Uuid::from_u128(1))),
            input: vec![-20.0],
            pre_fader: vec![-20.0],
            post_fader: vec![post_fader],
            reduction: Vec::new(),
            automix: None,
            automix_open: false,
        }
    }

    /// The latch sets at -0.1 dBFS and above, not below; it stays after the
    /// level falls, until the operator clears that meter or all of them.
    #[test]
    fn clip_latches_at_the_threshold_until_cleared() {
        let strip = MeterId::Strip(strip_frame(0.0).strip);
        let mut clips = Clips::default();
        let mut levels = StripLevels::default();
        levels.update(&strip_frame(-0.11), 1.0);
        assert!(!clips.latched(strip, levels.over_at), "below the threshold");
        levels.update(&strip_frame(CLIP_DB), 2.0);
        assert!(clips.latched(strip, levels.over_at), "at the threshold");
        levels.update(&strip_frame(-40.0), 9.0);
        assert!(clips.latched(strip, levels.over_at), "the level fell");
        clips.clear(strip, 9.0);
        assert!(!clips.latched(strip, levels.over_at), "cleared");
        levels.update(&strip_frame(3.0), 10.0);
        assert!(clips.latched(strip, levels.over_at), "a new over");

        let cue = MeterId::Cue;
        let mut cue_levels = Levels::default();
        cue_levels.update(&[-50.0, 0.0], 10.0);
        assert!(clips.latched(cue, cue_levels.over_at), "either side");
        clips.clear_all(11.0);
        assert!(!clips.latched(strip, levels.over_at));
        assert!(!clips.latched(cue, cue_levels.over_at));
    }
}
