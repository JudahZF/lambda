//! The automatic microphone mixer of a group of channels, in two modes:
//! gain sharing (the Dugan principle: each member's gain is its share of
//! the group's summed level) and NOM (a gate per member and an attenuation
//! by the number of open microphones). The contract is
//! `spec/dsp/automix.md`.
//!
//! The gain of frame `n` needs the level of every member at frame `n`, and
//! the members' buffers are separate. So a group runs in three passes over
//! a block: [`Member::detect`] for every member, [`Group::mix`] over all
//! members, then [`Member::apply`] for every member. The result does not
//! depend on how the frames are split into blocks.

use std::ops::RangeInclusive;

use crate::base::Mute;
use crate::{MAX_BLOCK_FRAMES, PARAM_RAMP_MS, SampleRate, Smoother, db_to_gain, flush_subnormal};

/// The detector attack, in milliseconds, on the mean square.
pub const ATTACK_MS: f32 = 5.0;
/// The detector release, in milliseconds, on the mean square.
pub const RELEASE_MS: f32 = 50.0;
/// The level added to every member's detector (−100 dBFS): no division by
/// zero, and silent members share the gain by weight.
pub const LEVEL_FLOOR: f32 = 1e-5;
/// The range of a member's weight, dB.
pub const WEIGHT_DB: RangeInclusive<f32> = -12.0..=12.0;
/// The range of the NOM gate threshold, dB below the loudest member.
pub const THRESHOLD_DB: RangeInclusive<f32> = -20.0..=0.0;
/// The NOM gate threshold of a new group, dB.
pub const DEFAULT_THRESHOLD_DB: f32 = -6.0;
/// The range of the NOM step, dB for each doubling of open microphones.
pub const NOM_STEP_DB: RangeInclusive<f32> = 0.0..=6.0;
/// The NOM step of a new group, dB.
pub const DEFAULT_NOM_STEP_DB: f32 = 3.0;
/// How fast a member's noise floor rises, dB per second.
pub const NOISE_RISE_DB_S: f32 = 6.0;
/// How far over its noise floor a member must be for its gate to open, dB.
pub const NOISE_MARGIN_DB: f32 = 10.0;
/// How long a NOM gate stays open after its member stops wanting it, ms.
pub const HOLD_MS: f32 = 500.0;
/// The gain of a closed NOM gate, dB.
pub const OFF_DB: f32 = -15.0;
/// The time of a NOM gate from closed to open, ms.
pub const OPEN_MS: f32 = 5.0;
/// The time of a NOM gate from open to closed, ms.
pub const CLOSE_MS: f32 = 200.0;
/// The time of the NOM gain for a change of 1, ms.
pub const NOM_SLEW_MS: f32 = 20.0;
/// In gain sharing, a member reads as open while its gain is this or more,
/// dB.
pub const OPEN_DB: f32 = -10.0;

/// How a group sets the gains of its members.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Each member's gain is its share of the summed level.
    #[default]
    GainSharing,
    /// A gate per member and an attenuation by the open count.
    Nom,
}

/// The one-pole coefficient of a time constant of `ms` at `rate`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are computed in f64 and stored as f32"
)]
fn coefficient(rate: SampleRate, ms: f32) -> f32 {
    let frames = f64::from(ms) / 1000.0 * f64::from(rate.hz());
    (1.0 - (-1.0 / frames).exp()) as f32
}

/// The frames of `ms` at `rate`, rounded, at least 1.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 1..=u32::MAX first"
)]
fn frames(rate: SampleRate, ms: f32) -> u32 {
    let frames = (f64::from(ms) / 1000.0 * f64::from(rate.hz())).round();
    frames.clamp(1.0, f64::from(u32::MAX)) as u32
}

/// `value` moved toward `target` by at most `up` (rising) or `down`
/// (falling).
fn toward(value: f32, target: f32, up: f32, down: f32) -> f32 {
    if target > value {
        (value + up).min(target)
    } else {
        (value - down).max(target)
    }
}

/// The detector, weight, participation and gain of one member of a group.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the switches and gate states of one member, each its own fact"
)]
pub struct Member {
    /// The mean-square level `m`.
    level: f32,
    /// The noise floor `v`.
    noise: f32,
    attack: f32,
    release: f32,
    /// The noise floor's rise per frame, `ρ`.
    rise: f32,
    /// The weight, linear gain.
    weight: Smoother,
    /// The participation `p`: unity while the member takes part.
    open: Mute,
    /// The target of `open`: true while the member takes part.
    active: bool,
    /// True for a chair member (NOM).
    chair: bool,
    /// The NOM gate hold, frames left.
    hold: u32,
    /// The NOM gate gain.
    gate: f32,
    /// True if this member is the last microphone (NOM): its gate opened
    /// most recently. A flag of the member, not an index of the group, so
    /// it moves with the member through a plan change and goes with it.
    last: bool,
    /// True while the NOM gate is open by its own hold, before the last
    /// microphone and chair rules.
    held_open: bool,
    /// True while the NOM gate is open, after those rules.
    gate_open: bool,
    /// The weighted level `l` of each frame of the block.
    levels: Box<[f32]>,
    /// True for each frame of the block when the member is clear of its
    /// noise floor.
    clear: Box<[bool]>,
    /// The participation `p` of each frame of the block.
    participation: Box<[f32]>,
    /// The gain `g` of each frame of the block, from [`Group::mix`].
    gains: Box<[f32]>,
    /// The least gain since the last [`Member::meter`].
    least: f32,
    /// True if the member was open at a frame since the last
    /// [`Member::meter`].
    opened: bool,
}

impl Member {
    /// A member with a silent detector, a closed gate, its weight in dB
    /// (clamped to [`WEIGHT_DB`]) and its participation settled: unity if
    /// `active`, else zero. Allocates.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "coefficients are computed in f64 and stored as f32"
    )]
    pub fn new(rate: SampleRate, weight_db: f32, active: bool) -> Self {
        let mut open = Mute::new(rate);
        open.set_muted(!active);
        open.reset();
        let rise = 10.0_f64.powf(f64::from(NOISE_RISE_DB_S) / (20.0 * f64::from(rate.hz())));
        Self {
            level: 0.0,
            noise: LEVEL_FLOOR,
            attack: coefficient(rate, ATTACK_MS),
            release: coefficient(rate, RELEASE_MS),
            rise: rise as f32,
            weight: Smoother::new(weight(weight_db), rate, PARAM_RAMP_MS),
            open,
            active,
            chair: false,
            hold: 0,
            gate: db_to_gain(OFF_DB),
            last: false,
            held_open: false,
            gate_open: false,
            levels: vec![0.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            clear: vec![false; MAX_BLOCK_FRAMES].into_boxed_slice(),
            participation: vec![0.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            gains: vec![1.0; MAX_BLOCK_FRAMES].into_boxed_slice(),
            least: 1.0,
            opened: false,
        }
    }

    /// Ramps the weight to `db` (clamped to [`WEIGHT_DB`]) over 20 ms. NaN
    /// is ignored.
    pub fn set_weight_db(&mut self, db: f32) {
        if !db.is_nan() {
            self.weight.set_target(weight(db));
        }
    }

    /// Ramps the participation over 5 ms: toward 1 if `active` (the group
    /// is on, the member is not bypassed and its strip is not muted), else
    /// toward 0, where the member passes at unity, adds nothing to the sum
    /// and its gate counts as closed.
    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        self.open.set_muted(!active);
    }

    /// Makes the member a chair (NOM): while its gate is open, the gates of
    /// the other members that are not chairs are closed.
    pub fn set_chair(&mut self, chair: bool) {
        self.chair = chair;
    }

    /// Clears the detector and the noise floor, closes the gate, and
    /// settles the weight and participation at their targets.
    pub fn reset(&mut self) {
        self.level = 0.0;
        self.noise = LEVEL_FLOOR;
        self.hold = 0;
        self.gate = db_to_gain(OFF_DB);
        self.last = false;
        self.held_open = false;
        self.gate_open = false;
        self.weight.jump(self.weight.target());
        self.open.reset();
        self.least = 1.0;
        self.opened = false;
    }

    /// The detector pass of `frames` frames (clamped to
    /// [`MAX_BLOCK_FRAMES`]): reads the member's sides (one or two),
    /// advances its detector, noise floor, weight and participation, and
    /// keeps their values for [`Group::mix`]. No allocation.
    pub fn detect(&mut self, sides: &[&[f32]], frames: usize) {
        let margin = db_to_gain(NOISE_MARGIN_DB);
        for n in 0..frames.min(MAX_BLOCK_FRAMES) {
            let square = (sides.iter()).fold(0.0_f32, |largest, side| {
                let sample = side.get(n).copied().unwrap_or(0.0);
                largest.max(sample * sample)
            });
            let a = if square > self.level {
                self.attack
            } else {
                self.release
            };
            self.level = flush_subnormal(self.level + a * (square - self.level));
            let r = self.level.sqrt() + LEVEL_FLOOR;
            self.noise = r.min(self.noise * self.rise);
            self.clear[n] = r >= margin * self.noise;
            self.levels[n] = self.weight.tick() * r;
            self.participation[n] = self.open.next_gain();
        }
    }

    /// The gain pass of `frames` frames, after [`Group::mix`]: multiplies
    /// each side by the member's gain, 0 to 1. No allocation.
    pub fn apply(&mut self, sides: &mut [&mut [f32]], frames: usize) {
        for n in 0..frames.min(MAX_BLOCK_FRAMES) {
            let gain = self.gains[n];
            for side in sides.iter_mut() {
                if let Some(sample) = side.get_mut(n) {
                    *sample = flush_subnormal(*sample * gain);
                }
            }
        }
    }

    /// The largest gain reduction since the last call, in positive dB, and
    /// true if the member was open at a frame since then; then a new start.
    /// No allocation.
    pub fn meter(&mut self) -> (f32, bool) {
        let least = std::mem::replace(&mut self.least, 1.0);
        let opened = std::mem::replace(&mut self.opened, false);
        ((-crate::gain_to_db(least)).max(0.0), opened)
    }

    /// Keeps `gain` as the gain of frame `n`, for the meter too.
    fn set_gain(&mut self, n: usize, gain: f32, open: bool) {
        self.gains[n] = gain;
        self.least = self.least.min(gain);
        self.opened |= open && self.active;
    }
}

/// The group's state and its pass over the members.
#[derive(Debug)]
pub struct Group {
    mode: Mode,
    /// The NOM threshold `T`, linear.
    threshold: f32,
    /// The NOM step, dB.
    step_db: f32,
    /// The NOM gain `nom`.
    nom: f32,
    /// The NOM gain target, and the open count and step it is for.
    nom_target: (f32, usize, f32),
    /// The gate hold `H`, frames.
    hold: u32,
    /// The closed gate gain.
    off: f32,
    /// The gate's opening and closing steps per frame.
    up: f32,
    down: f32,
    /// The NOM gain's step per frame.
    slew: f32,
    /// [`OPEN_DB`], linear.
    open_gain: f32,
}

impl Group {
    /// A group in `mode` at the default threshold and step, with the NOM
    /// gain at 1. The last microphone is a flag of each [`Member`], so the
    /// group holds no index into its members.
    pub fn new(rate: SampleRate, mode: Mode) -> Self {
        let off = db_to_gain(OFF_DB);
        #[allow(
            clippy::cast_precision_loss,
            reason = "ramp lengths are far below 2^24"
        )]
        let per = |ms: f32| 1.0 / frames(rate, ms) as f32;
        Self {
            mode,
            threshold: db_to_gain(DEFAULT_THRESHOLD_DB),
            step_db: DEFAULT_NOM_STEP_DB,
            nom: 1.0,
            nom_target: (1.0, 1, DEFAULT_NOM_STEP_DB),
            hold: frames(rate, HOLD_MS),
            off,
            up: (1.0 - off) * per(OPEN_MS),
            down: (1.0 - off) * per(CLOSE_MS),
            slew: per(NOM_SLEW_MS),
            open_gain: db_to_gain(OPEN_DB),
        }
    }

    /// The mode.
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// Sets the NOM threshold, dB below the loudest member (clamped to
    /// [`THRESHOLD_DB`]). NaN is ignored.
    pub fn set_threshold_db(&mut self, db: f32) {
        if !db.is_nan() {
            self.threshold = db_to_gain(db.clamp(*THRESHOLD_DB.start(), *THRESHOLD_DB.end()));
        }
    }

    /// Sets the NOM step, dB for each doubling of open microphones (clamped
    /// to [`NOM_STEP_DB`]). NaN is ignored.
    pub fn set_nom_step_db(&mut self, db: f32) {
        if !db.is_nan() {
            self.step_db = db.clamp(*NOM_STEP_DB.start(), *NOM_STEP_DB.end());
        }
    }

    /// The group's pass over `frames` frames, after [`Member::detect`] of
    /// every member: sets each member's gain of each frame by the mode. No
    /// allocation.
    pub fn mix(&mut self, members: &mut [Member], frames: usize) {
        for n in 0..frames.min(MAX_BLOCK_FRAMES) {
            match self.mode {
                Mode::GainSharing => self.share(members, n),
                Mode::Nom => self.nom(members, n),
            }
        }
    }

    /// One frame of gain sharing.
    fn share(&self, members: &mut [Member], n: usize) {
        let contribution = |member: &Member| member.participation[n] * member.levels[n];
        let sum: f32 = members.iter().map(contribution).fold(0.0, |s, c| s + c);
        let reciprocal = if sum > 0.0 { 1.0 / sum } else { 0.0 };
        for member in members.iter_mut() {
            let share = contribution(member) * reciprocal;
            let gain = 1.0 - member.participation[n] * (1.0 - share);
            member.set_gain(n, gain, gain >= self.open_gain);
        }
    }

    /// One frame of NOM.
    fn nom(&mut self, members: &mut [Member], n: usize) {
        let loudest = (members.iter())
            .filter(|member| member.active)
            .map(|member| member.levels[n])
            .fold(0.0_f32, f32::max);
        let threshold = self.threshold * loudest;
        let mut any_open = false;
        // The last member in member order whose gate opens in this frame
        // becomes the last microphone.
        let mut opened = None;
        for (index, member) in members.iter_mut().enumerate() {
            let want = member.active && member.clear[n] && member.levels[n] >= threshold;
            member.hold = if want {
                self.hold
            } else {
                member.hold.saturating_sub(1)
            };
            let open = member.active && member.hold > 0;
            if open && !member.held_open {
                opened = Some(index);
            }
            member.held_open = open;
            member.gate_open = open;
            any_open |= open;
        }
        for (index, member) in members.iter_mut().enumerate() {
            if opened.is_some() {
                member.last = opened == Some(index);
            }
            // A member that stops taking part is no longer the last.
            member.last &= member.active;
            member.gate_open |= !any_open && member.last;
        }
        let chair = members
            .iter()
            .any(|member| member.gate_open && member.chair);
        let mut count = 0;
        for member in members.iter_mut() {
            member.gate_open &= !chair || member.chair;
            count += usize::from(member.gate_open);
        }
        let count = count.max(1);
        if (count, self.step_db) != (self.nom_target.1, self.nom_target.2) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                reason = "the target is computed in f64 and stored as f32; counts are small"
            )]
            let target =
                10.0_f64.powf(-f64::from(self.step_db) * (count as f64).log2() / 20.0) as f32;
            self.nom_target = (target, count, self.step_db);
        }
        self.nom = toward(self.nom, self.nom_target.0, self.slew, self.slew);
        for member in members.iter_mut() {
            let target = if member.gate_open { 1.0 } else { self.off };
            member.gate = toward(member.gate, target, self.up, self.down);
            let open = member.gate_open;
            let gain = 1.0 - member.participation[n] * (1.0 - member.gate * self.nom);
            member.set_gain(n, gain, open);
        }
    }
}

/// The linear weight of `db`, clamped to [`WEIGHT_DB`].
fn weight(db: f32) -> f32 {
    db_to_gain(db.clamp(*WEIGHT_DB.start(), *WEIGHT_DB.end()))
}
