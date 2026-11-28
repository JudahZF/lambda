//! Bus formats, the surround panner and the fold to stereo. The contract is
//! `spec/dsp/base.md`, "Bus formats".

use std::f64::consts::FRAC_PI_2;
use std::ops::Range;

use crate::base::{Ramp, balance_gains, pan_gains, ramp_frames};
use crate::{PARAM_RAMP_MS, SampleRate, Width};

/// The most channels of a bus: 7.1.4.
pub const MAX_BUS_CHANNELS: usize = 12;

/// One gain per channel of a bus, in the format's order. Channels past the
/// format's count are 0.
pub type Gains = [f32; MAX_BUS_CHANNELS];

/// The fold gain of C and of every surround and height channel:
/// `round_f32(1/sqrt(2))`, as ITU-R BS.775.
pub const FOLD_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The default spread of a stereo source, in degrees: its sides land on L
/// and R.
pub const DEFAULT_SPREAD_DEG: f32 = 30.0;

/// The elevation of the height layer, in degrees (ITU-R BS.2051, the upper
/// layer). At and above it a source plays from the height layer alone.
pub const HEIGHT_DEG: f64 = 30.0;

/// The azimuth of the two images of the divergence, each side of the
/// source, in degrees.
const DIVERGENCE_DEG: f64 = 30.0;

/// The format of a bus: its channel count and order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BusFormat {
    /// One channel.
    Mono,
    /// L R.
    Stereo,
    /// L R C.
    Lcr,
    /// L R C LFE Ls Rs.
    Surround51,
    /// L R C LFE Lss Rss Lrs Rrs.
    Surround71,
    /// L R C LFE Ls Rs Ltf Rtf Ltr Rtr.
    Surround514,
    /// L R C LFE Lss Rss Lrs Rrs Ltf Rtf Ltr Rtr.
    Surround714,
}

/// Where a loudspeaker plays in the fold to stereo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The left side: into `Lo`.
    Left,
    /// The right side: into `Ro`.
    Right,
    /// The centre (and the one channel of a mono bus): into both.
    Centre,
    /// The low-frequency effects channel: no direction, not in the fold.
    Lfe,
}

/// One channel of a format: its label and its nominal direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speaker {
    /// The short label, for example `Ls`.
    pub label: &'static str,
    /// Its side.
    pub side: Side,
    /// Azimuth in degrees, positive to the right. 0 for LFE.
    pub azimuth: f64,
    /// True for the height layer.
    pub height: bool,
}

const fn ear(label: &'static str, side: Side, azimuth: f64) -> Speaker {
    Speaker {
        label,
        side,
        azimuth,
        height: false,
    }
}

const fn top(label: &'static str, side: Side, azimuth: f64) -> Speaker {
    Speaker {
        label,
        side,
        azimuth,
        height: true,
    }
}

const L: Speaker = ear("L", Side::Left, -30.0);
const R: Speaker = ear("R", Side::Right, 30.0);
const C: Speaker = ear("C", Side::Centre, 0.0);
const LFE: Speaker = ear("LFE", Side::Lfe, 0.0);
const LS: Speaker = ear("Ls", Side::Left, -110.0);
const RS: Speaker = ear("Rs", Side::Right, 110.0);
const LSS: Speaker = ear("Lss", Side::Left, -90.0);
const RSS: Speaker = ear("Rss", Side::Right, 90.0);
const LRS: Speaker = ear("Lrs", Side::Left, -135.0);
const RRS: Speaker = ear("Rrs", Side::Right, 135.0);

const MONO: [Speaker; 1] = [ear("M", Side::Centre, 0.0)];
const STEREO: [Speaker; 2] = [L, R];
const LCR: [Speaker; 3] = [L, R, C];
const S51: [Speaker; 6] = [L, R, C, LFE, LS, RS];
const S71: [Speaker; 8] = [L, R, C, LFE, LSS, RSS, LRS, RRS];
const S514: [Speaker; 10] = [
    L,
    R,
    C,
    LFE,
    LS,
    RS,
    top("Ltf", Side::Left, -30.0),
    top("Rtf", Side::Right, 30.0),
    top("Ltr", Side::Left, -110.0),
    top("Rtr", Side::Right, 110.0),
];
const S714: [Speaker; 12] = [
    L,
    R,
    C,
    LFE,
    LSS,
    RSS,
    LRS,
    RRS,
    top("Ltf", Side::Left, -45.0),
    top("Rtf", Side::Right, 45.0),
    top("Ltr", Side::Left, -135.0),
    top("Rtr", Side::Right, 135.0),
];

impl BusFormat {
    /// Every format, fewest channels first.
    pub const ALL: [Self; 7] = [
        Self::Mono,
        Self::Stereo,
        Self::Lcr,
        Self::Surround51,
        Self::Surround71,
        Self::Surround514,
        Self::Surround714,
    ];

    /// The channels, in order.
    pub const fn speakers(self) -> &'static [Speaker] {
        match self {
            Self::Mono => &MONO,
            Self::Stereo => &STEREO,
            Self::Lcr => &LCR,
            Self::Surround51 => &S51,
            Self::Surround71 => &S71,
            Self::Surround514 => &S514,
            Self::Surround714 => &S714,
        }
    }

    /// The channel count.
    pub const fn channels(self) -> usize {
        self.speakers().len()
    }

    /// The wire code: the channel count.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a format has at most 12 channels"
    )]
    pub const fn code(self) -> u8 {
        self.channels() as u8
    }

    /// The format with this code (its channel count), if any.
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.code() == code)
    }

    /// The format with this channel count, if any.
    pub fn from_channels(channels: usize) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|format| format.channels() == channels)
    }

    /// The name for people: `Mono`, `Stereo`, `LCR`, `5.1` and so on.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mono => "Mono",
            Self::Stereo => "Stereo",
            Self::Lcr => "LCR",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
            Self::Surround514 => "5.1.4",
            Self::Surround714 => "7.1.4",
        }
    }

    /// The width of a mono or stereo format, `None` for a surround format.
    pub const fn width(self) -> Option<Width> {
        match self {
            Self::Mono => Some(Width::Mono),
            Self::Stereo => Some(Width::Stereo),
            _ => None,
        }
    }

    /// The width of the FX instances of a bus in this format: mono for a
    /// mono bus, else stereo (a surround bus runs its pairs as stereo
    /// kernels).
    pub const fn kernel_width(self) -> Width {
        match self {
            Self::Mono => Width::Mono,
            _ => Width::Stereo,
        }
    }

    /// True for a format with more than two channels.
    pub const fn is_surround(self) -> bool {
        self.channels() > 2
    }

    /// The index of the LFE channel, if the format has one.
    pub const fn lfe(self) -> Option<usize> {
        match self {
            Self::Mono | Self::Stereo | Self::Lcr => None,
            _ => Some(3),
        }
    }

    /// True for a format with a height layer.
    pub const fn has_height(self) -> bool {
        matches!(self, Self::Surround514 | Self::Surround714)
    }

    /// The channel groups that a native FX runs on: each left and right
    /// pair, and each other channel alone, in channel order.
    pub fn groups(self) -> impl Iterator<Item = Range<usize>> {
        let speakers = self.speakers();
        let mut start = 0;
        std::iter::from_fn(move || {
            let first = speakers.get(start)?;
            let pair = first.side == Side::Left
                && speakers
                    .get(start + 1)
                    .is_some_and(|next| next.side == Side::Right);
            let group = start..start + if pair { 2 } else { 1 };
            start = group.end;
            Some(group)
        })
    }
}

impl From<Width> for BusFormat {
    fn from(width: Width) -> Self {
        match width {
            Width::Mono => Self::Mono,
            Width::Stereo => Self::Stereo,
        }
    }
}

/// The position of a source on a surround bus, in DSP units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    /// Degrees, −180 to +180, 0 at the front, positive to the right.
    pub azimuth: f32,
    /// Degrees above the ear layer, 0 to 90.
    pub elevation: f32,
    /// 0 to 1.
    pub divergence: f32,
    /// The centre share, 0 to 1.
    pub centre: f32,
    /// The half-angle between the sides of a stereo source, 0 to 90°.
    pub spread: f32,
}

impl Default for Position {
    fn default() -> Self {
        Self {
            azimuth: 0.0,
            elevation: 0.0,
            divergence: 0.0,
            centre: 1.0,
            spread: DEFAULT_SPREAD_DEG,
        }
    }
}

/// Gain vectors with their power weights, before the square root.
struct Terms {
    items: [(f64, [f64; MAX_BUS_CHANNELS]); MAX_BUS_CHANNELS],
    len: usize,
}

impl Terms {
    const fn new() -> Self {
        Self {
            items: [(0.0, [0.0; MAX_BUS_CHANNELS]); MAX_BUS_CHANNELS],
            len: 0,
        }
    }

    /// Adds a term with a weight above 0.
    fn push(&mut self, weight: f64, gains: [f64; MAX_BUS_CHANNELS]) {
        if weight > 0.0 && self.len < self.items.len() {
            self.items[self.len] = (weight, gains);
            self.len += 1;
        }
    }

    /// The gains: the one term's own gains when it has weight 1, else the
    /// square root of the weighted sum of squares.
    #[allow(clippy::cast_possible_truncation, reason = "gains are stored as f32")]
    fn gains(&self) -> Gains {
        let mut out = [0.0; MAX_BUS_CHANNELS];
        match &self.items[..self.len] {
            [(weight, gains)] if weight.to_bits() == 1.0_f64.to_bits() => {
                for (out, gain) in out.iter_mut().zip(gains) {
                    *out = *gain as f32;
                }
            }
            terms => {
                for (k, out) in out.iter_mut().enumerate() {
                    let power: f64 = terms
                        .iter()
                        .map(|(weight, gains)| weight * gains[k] * gains[k])
                        .sum();
                    *out = power.sqrt() as f32;
                }
            }
        }
        out
    }
}

/// The pair gains of azimuth `azimuth` on one ring layer of `format`: the
/// loudspeakers of the layer (`height`), C left out unless `centre`.
fn ring_gains(
    format: BusFormat,
    height: bool,
    centre: bool,
    azimuth: f64,
) -> [f64; MAX_BUS_CHANNELS] {
    let mut gains = [0.0; MAX_BUS_CHANNELS];
    let mut ring = [(0_usize, 0.0_f64); MAX_BUS_CHANNELS];
    let mut count = 0;
    for (index, speaker) in format.speakers().iter().enumerate() {
        let used = match speaker.side {
            Side::Lfe => false,
            Side::Centre => centre,
            Side::Left | Side::Right => true,
        };
        if used && speaker.height == height {
            ring[count] = (index, speaker.azimuth);
            count += 1;
        }
    }
    let ring = &mut ring[..count];
    ring.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
    let Some(&(first_index, first)) = ring.first() else {
        return gains;
    };
    if ring.len() == 1 {
        gains[first_index] = 1.0;
        return gains;
    }
    let azimuth = if azimuth.is_finite() { azimuth } else { 0.0 };
    let azimuth = first + (azimuth - first).rem_euclid(360.0);
    let i = ring
        .iter()
        .rposition(|speaker| speaker.1 <= azimuth)
        .unwrap_or(0);
    let (low, low_index) = (ring[i].1, ring[i].0);
    let (high, high_index) = match ring.get(i + 1) {
        Some(&(index, azimuth)) => (azimuth, index),
        None => (first + 360.0, first_index),
    };
    let t = (azimuth - low) / (high - low);
    if t <= 0.0 {
        gains[low_index] = 1.0;
    } else {
        gains[low_index] = (t * FRAC_PI_2).cos();
        gains[high_index] = (t * FRAC_PI_2).sin();
    }
    gains
}

/// Clamps a control to `range`; NaN selects `default`.
fn control(value: f32, low: f32, high: f32, default: f32) -> f64 {
    f64::from(if value.is_nan() {
        default
    } else {
        value.clamp(low, high)
    })
}

/// The panner gains of a mono source at `position` on a surround bus of
/// `format` other than LCR (`spec/dsp/base.md`, "Panner gains"). The spread
/// is not used. On a mono, stereo or LCR bus the gains are of the front
/// pair or ring of that format with the same rules.
pub fn position_gains(format: BusFormat, position: Position) -> Gains {
    let azimuth = control(position.azimuth, f32::NEG_INFINITY, f32::INFINITY, 0.0);
    let elevation = control(position.elevation, 0.0, 90.0, 0.0);
    let divergence = control(position.divergence, 0.0, 1.0, 0.0);
    let centre = control(position.centre, 0.0, 1.0, 1.0);
    let (ear, top) = if format.has_height() {
        let h = (elevation / HEIGHT_DEG).min(1.0);
        if h <= 0.0 {
            (1.0, 0.0)
        } else if h >= 1.0 {
            (0.0, 1.0)
        } else {
            let (u, v) = ((h * FRAC_PI_2).cos(), (h * FRAC_PI_2).sin());
            (u * u, v * v)
        }
    } else {
        (1.0, 0.0)
    };
    let has_centre = format.speakers().iter().any(|s| s.side == Side::Centre);
    let images = [
        (1.0 - 2.0 * divergence / 3.0, 0.0),
        (divergence / 3.0, -DIVERGENCE_DEG),
        (divergence / 3.0, DIVERGENCE_DEG),
    ];
    let mut terms = Terms::new();
    for (layer, height) in [(ear, false), (top, true)] {
        if layer <= 0.0 {
            continue;
        }
        for (image, offset) in images {
            let weight = layer * image;
            if weight <= 0.0 {
                continue;
            }
            let at = azimuth + offset;
            if !height && has_centre {
                terms.push(weight * centre, ring_gains(format, false, true, at));
                terms.push(
                    weight * (1.0 - centre),
                    ring_gains(format, false, false, at),
                );
            } else {
                terms.push(weight, ring_gains(format, height, true, at));
            }
        }
    }
    terms.gains()
}

/// The panner gains of a mono source on an LCR bus at pan position `pan`
/// (−1 to +1) with the centre share `centre` (0 to 1). At centre share 0,
/// L and R are [`pan_gains`], bit for bit.
pub fn lcr_gains(pan: f32, centre: f32) -> Gains {
    let p = control(pan, -1.0, 1.0, 0.0);
    let c = control(centre, 0.0, 1.0, 1.0);
    let mut without = [0.0; MAX_BUS_CHANNELS];
    for (out, gain) in without.iter_mut().zip(pan_gains(pan)) {
        *out = f64::from(gain);
    }
    let mut with = [0.0; MAX_BUS_CHANNELS];
    let (left, right, middle) = (0, 1, 2);
    if p >= 1.0 {
        with[right] = 1.0;
    } else if p < 0.0 {
        let t = p + 1.0;
        if t <= 0.0 {
            with[left] = 1.0;
        } else {
            with[left] = (t * FRAC_PI_2).cos();
            with[middle] = (t * FRAC_PI_2).sin();
        }
    } else if p <= 0.0 {
        with[middle] = 1.0;
    } else {
        with[middle] = (p * FRAC_PI_2).cos();
        with[right] = (p * FRAC_PI_2).sin();
    }
    let mut terms = Terms::new();
    terms.push(c, with);
    terms.push(1.0 - c, without);
    terms.gains()
}

/// The gains of one source on a bus of `format`: index 0 for a mono source
/// or the left side of a stereo source, index 1 for the right side (zero
/// for a mono source). The pan `pan` is the control of mono, stereo and
/// LCR formats, the position of the others.
pub fn source_gains(format: BusFormat, pan: f32, position: Position, stereo: bool) -> [Gains; 2] {
    let mut out = [[0.0; MAX_BUS_CHANNELS]; 2];
    match (format, stereo) {
        (BusFormat::Mono, _) => {
            out[0][0] = 1.0;
            out[1][0] = f32::from(u8::from(stereo));
        }
        (BusFormat::Stereo, false) => out[0][..2].copy_from_slice(&pan_gains(pan)),
        (BusFormat::Stereo | BusFormat::Lcr, true) => {
            let [left, right] = balance_gains(pan);
            out[0][0] = left;
            out[1][1] = right;
        }
        (BusFormat::Lcr, false) => out[0] = lcr_gains(pan, position.centre),
        (_, false) => out[0] = position_gains(format, position),
        (_, true) => {
            let spread = if position.spread.is_nan() {
                DEFAULT_SPREAD_DEG
            } else {
                position.spread.clamp(0.0, 90.0)
            };
            let side = |sign: f32| Position {
                azimuth: position.azimuth + sign * spread,
                ..position
            };
            out[0] = position_gains(format, side(-1.0));
            out[1] = position_gains(format, side(1.0));
        }
    }
    out
}

/// The frames of one segment of a moving position panner: it computes its
/// gains at the end of each segment and ramps them linearly from the
/// gains before (`spec/dsp/base.md`, "Moving positions").
pub const PAN_SEGMENT_FRAMES: u32 = 16;

/// The panner of one send to a bus of any format, with the 20 ms linear
/// ramp of the pan on every value. It recomputes its gains only while a
/// value ramps or the source width changes: on LCR every frame, on the
/// position formats once per segment of [`PAN_SEGMENT_FRAMES`], with a
/// linear ramp of the gains between. No allocation after `new`.
#[derive(Debug)]
pub struct SurroundPan {
    format: BusFormat,
    pan: Ramp,
    azimuth: Ramp,
    elevation: Ramp,
    divergence: Ramp,
    centre: Ramp,
    spread: Ramp,
    /// The source width of `gains` (true: stereo); `None` before the first
    /// frame.
    stereo: Option<bool>,
    gains: [Gains; 2],
    /// The gains at the start of the running segment.
    from: [Gains; 2],
    /// The gains at its end.
    to: [Gains; 2],
    /// The frames of the running segment that have played, and its length.
    /// No segment runs while `step == length`.
    step: u32,
    length: u32,
}

impl SurroundPan {
    /// A settled panner at the centre with the default position.
    pub fn new(rate: SampleRate, format: BusFormat) -> Self {
        let frames = ramp_frames(rate, PARAM_RAMP_MS);
        let position = Position::default();
        Self {
            format,
            pan: Ramp::new(0.0, frames),
            azimuth: Ramp::new(position.azimuth, frames),
            elevation: Ramp::new(position.elevation, frames),
            divergence: Ramp::new(position.divergence, frames),
            centre: Ramp::new(position.centre, frames),
            spread: Ramp::new(position.spread, frames),
            stereo: None,
            gains: [[0.0; MAX_BUS_CHANNELS]; 2],
            from: [[0.0; MAX_BUS_CHANNELS]; 2],
            to: [[0.0; MAX_BUS_CHANNELS]; 2],
            step: 0,
            length: 0,
        }
    }

    /// The format of the destination bus.
    pub const fn format(&self) -> BusFormat {
        self.format
    }

    /// Sets the pan or balance position, −1 to +1. NaN is ignored.
    pub fn set_pan(&mut self, pan: f32) {
        set(&mut self.pan, pan, -1.0, 1.0);
    }

    /// Sets the azimuth, −180 to +180°. NaN is ignored.
    pub fn set_azimuth(&mut self, degrees: f32) {
        set(&mut self.azimuth, degrees, -180.0, 180.0);
    }

    /// Sets the elevation, 0 to 90°. NaN is ignored.
    pub fn set_elevation(&mut self, degrees: f32) {
        set(&mut self.elevation, degrees, 0.0, 90.0);
    }

    /// Sets the divergence, 0 to 1. NaN is ignored.
    pub fn set_divergence(&mut self, share: f32) {
        set(&mut self.divergence, share, 0.0, 1.0);
    }

    /// Sets the centre share, 0 to 1. NaN is ignored.
    pub fn set_centre(&mut self, share: f32) {
        set(&mut self.centre, share, 0.0, 1.0);
    }

    /// Sets the spread of a stereo source, 0 to 90°. NaN is ignored.
    pub fn set_spread(&mut self, degrees: f32) {
        set(&mut self.spread, degrees, 0.0, 90.0);
    }

    /// Jumps every value to its target.
    pub fn reset(&mut self) {
        for ramp in self.ramps() {
            ramp.reset();
        }
        self.stereo = None;
        self.step = self.length;
    }

    /// Advances one frame and returns the gains of a mono source (index 0)
    /// or of the two sides of a stereo source. A width change takes the
    /// gains of the current values at once.
    #[inline]
    pub fn next_gains(&mut self, stereo: bool) -> &[Gains; 2] {
        if self.settled(stereo) {
            return &self.gains;
        }
        if self.stereo == Some(stereo) && self.step < self.length {
            self.step += 1;
            self.gains = if self.step == self.length {
                self.to
            } else {
                lerp(&self.from, &self.to, self.step, self.length)
            };
            return &self.gains;
        }
        let moving = self.ramps().iter().any(|ramp| !ramp.is_settled());
        if self.stereo != Some(stereo) || (moving && self.format == BusFormat::Lcr) {
            for ramp in self.ramps() {
                ramp.tick();
            }
            self.gains = self.current(stereo);
            self.stereo = Some(stereo);
            self.step = self.length;
        } else if moving {
            let mut length = 0;
            while length < PAN_SEGMENT_FRAMES && self.ramps().iter().any(|ramp| !ramp.is_settled())
            {
                for ramp in self.ramps() {
                    ramp.tick();
                }
                length += 1;
            }
            self.from = self.gains;
            self.to = self.current(stereo);
            self.length = length;
            self.step = 1;
            self.gains = if length == 1 {
                self.to
            } else {
                lerp(&self.from, &self.to, 1, length)
            };
        }
        &self.gains
    }

    /// Advances the values one frame without computing gains, for a panner
    /// whose gains are not in use: the next [`SurroundPan::next_gains`]
    /// computes the gains of the values then. Does nothing while settled.
    pub fn skip(&mut self) {
        if self.ramps().iter().any(|ramp| !ramp.is_settled()) {
            for ramp in self.ramps() {
                ramp.tick();
            }
            self.stereo = None;
            self.step = self.length;
        }
    }

    /// The gains of the current values.
    fn current(&self, stereo: bool) -> [Gains; 2] {
        let position = Position {
            azimuth: self.azimuth.value(),
            elevation: self.elevation.value(),
            divergence: self.divergence.value(),
            centre: self.centre.value(),
            spread: self.spread.value(),
        };
        source_gains(self.format, self.pan.value(), position, stereo)
    }

    /// True while no value ramps, no segment runs and the gains are current
    /// for `stereo`.
    pub fn settled(&self, stereo: bool) -> bool {
        self.stereo == Some(stereo)
            && self.step >= self.length
            && [
                &self.pan,
                &self.azimuth,
                &self.elevation,
                &self.divergence,
                &self.centre,
                &self.spread,
            ]
            .iter()
            .all(|ramp| ramp.is_settled())
    }

    fn ramps(&mut self) -> [&mut Ramp; 6] {
        [
            &mut self.pan,
            &mut self.azimuth,
            &mut self.elevation,
            &mut self.divergence,
            &mut self.centre,
            &mut self.spread,
        ]
    }
}

/// The gains `step / length` of the way from `from` to `to`, each rounded
/// once to `f32`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "audio gains use f32 precision"
)]
fn lerp(from: &[Gains; 2], to: &[Gains; 2], step: u32, length: u32) -> [Gains; 2] {
    let fraction = f64::from(step) / f64::from(length);
    let mut out = [[0.0; MAX_BUS_CHANNELS]; 2];
    for ((out, from), to) in out.iter_mut().zip(from).zip(to) {
        for ((out, &from), &to) in out.iter_mut().zip(from).zip(to) {
            *out = (f64::from(from) + (f64::from(to) - f64::from(from)) * fraction) as f32;
        }
    }
    out
}

/// Sets a ramp target clamped to `low..=high`. NaN is ignored.
fn set(ramp: &mut Ramp, value: f32, low: f32, high: f32) {
    if !value.is_nan() {
        ramp.set_target(value.clamp(low, high));
    }
}

/// The fold to stereo of one frame of a bus of `format`, `[Lo, Ro]`;
/// `sample(k)` is channel `k` (`spec/dsp/base.md`, "Fold to stereo"). LFE
/// is dropped. A mono frame plays on both sides; a stereo frame is
/// unchanged.
#[inline]
pub fn fold_frame(format: BusFormat, sample: impl Fn(usize) -> f32) -> [f32; 2] {
    let speakers = format.speakers();
    if speakers.len() == 1 {
        let mono = sample(0);
        return [mono, mono];
    }
    let mut left = sample(0);
    let mut right = sample(1);
    for (k, speaker) in speakers.iter().enumerate().skip(2) {
        let scaled = FOLD_GAIN * sample(k);
        match speaker.side {
            Side::Centre => {
                left += scaled;
                right += scaled;
            }
            Side::Left => left += scaled,
            Side::Right => right += scaled,
            Side::Lfe => {}
        }
    }
    [left, right]
}

/// Writes the fold to stereo of the planar `channels` of a bus of `format`
/// into `left` and `right` (equal lengths). A missing channel reads 0.
///
/// It runs channel by channel over the block. Each frame gets the same
/// operations in the same order as [`fold_frame`], so the result is bit for
/// bit the same.
pub fn fold(format: BusFormat, channels: &[&[f32]], left: &mut [f32], right: &mut [f32]) {
    debug_assert_eq!(left.len(), right.len());
    let channel = |k: usize| channels.get(k).copied().unwrap_or_default();
    let speakers = format.speakers();
    copy_padded(channel(0), left);
    copy_padded(channel(usize::from(speakers.len() > 1)), right);
    for (k, speaker) in speakers.iter().enumerate().skip(2) {
        let samples = channel(k);
        match speaker.side {
            Side::Centre => {
                add_folded(samples, left);
                add_folded(samples, right);
            }
            Side::Left => add_folded(samples, left),
            Side::Right => add_folded(samples, right),
            Side::Lfe => {}
        }
    }
}

/// Copies `source` into `destination`; frames past the end of `source` are 0.
fn copy_padded(source: &[f32], destination: &mut [f32]) {
    let frames = source.len().min(destination.len());
    let (head, tail) = destination.split_at_mut(frames);
    head.copy_from_slice(&source[..frames]);
    tail.fill(0.0);
}

/// Adds `FOLD_GAIN * x` to each frame of `destination`, with `x = 0` past
/// the end of `source`. The product and the sum round separately.
fn add_folded(source: &[f32], destination: &mut [f32]) {
    let frames = source.len().min(destination.len());
    let (head, tail) = destination.split_at_mut(frames);
    for (destination, &sample) in head.iter_mut().zip(source) {
        *destination += FOLD_GAIN * sample;
    }
    // A missing sample still adds `+0`: it turns a `-0` sum into `+0`.
    for destination in tail {
        *destination += FOLD_GAIN * 0.0;
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the spec names exact gains")]
mod tests {
    use super::*;

    const SURROUND: [BusFormat; 4] = [
        BusFormat::Surround51,
        BusFormat::Surround71,
        BusFormat::Surround514,
        BusFormat::Surround714,
    ];

    fn at(azimuth: f32) -> Position {
        Position {
            azimuth,
            ..Position::default()
        }
    }

    fn index(format: BusFormat, label: &str) -> usize {
        (format.speakers().iter())
            .position(|speaker| speaker.label == label)
            .expect("the format has the channel")
    }

    /// Exactly 1 on `label` and exactly 0 on every other channel.
    fn alone(gains: &Gains, format: BusFormat, label: &str) {
        let only = index(format, label);
        for (k, gain) in gains.iter().enumerate() {
            let expected = if k == only { 1.0_f32 } else { 0.0 };
            assert_eq!(gain.to_bits(), expected.to_bits(), "{format:?} {label} {k}");
        }
    }

    fn power(gains: &Gains) -> f64 {
        gains.iter().map(|g| f64::from(*g) * f64::from(*g)).sum()
    }

    /// The named points of the spec: a source at a loudspeaker's azimuth
    /// plays from it alone, and C alone at azimuth 0 with centre share 100.
    #[test]
    fn a_source_at_a_loudspeaker_plays_from_it_alone() {
        for format in SURROUND {
            for speaker in format.speakers() {
                if speaker.side == Side::Lfe || speaker.height {
                    continue;
                }
                #[allow(clippy::cast_possible_truncation, reason = "whole degrees")]
                let gains = position_gains(format, at(speaker.azimuth as f32));
                alone(&gains, format, speaker.label);
            }
        }
        let gains = position_gains(
            BusFormat::Surround714,
            Position {
                azimuth: 45.0,
                elevation: 30.0,
                ..Position::default()
            },
        );
        alone(&gains, BusFormat::Surround714, "Rtf");
    }

    /// At centre share 0 a centred source is a phantom centre: L and R at
    /// the pan law's centre, C silent.
    #[test]
    fn centre_share_zero_is_a_phantom_centre() {
        let gains = position_gains(
            BusFormat::Surround51,
            Position {
                centre: 0.0,
                ..Position::default()
            },
        );
        let half = pan_gains(0.0)[0];
        assert!((gains[0] - half).abs() < 1e-7 && (gains[1] - half).abs() < 1e-7);
        assert_eq!(gains[2], 0.0);
    }

    /// The power sum is 1 over a grid of positions on every format.
    #[test]
    fn the_power_sum_is_one_everywhere() {
        for format in SURROUND {
            for azimuth in (-180..=180).step_by(5) {
                for elevation in [0.0, 10.0, 15.0, 30.0, 60.0, 90.0] {
                    for divergence in [0.0, 0.25, 0.5, 1.0] {
                        for centre in [0.0, 0.5, 1.0] {
                            #[allow(clippy::cast_precision_loss, reason = "whole degrees")]
                            let gains = position_gains(
                                format,
                                Position {
                                    azimuth: azimuth as f32,
                                    elevation,
                                    divergence,
                                    centre,
                                    spread: 30.0,
                                },
                            );
                            let sum = power(&gains);
                            assert!((sum - 1.0).abs() < 1e-6, "{format:?} {azimuth} {sum}");
                            if let Some(lfe) = format.lfe() {
                                assert_eq!(gains[lfe], 0.0);
                            }
                        }
                    }
                }
            }
        }
        for pan in -20..=20 {
            for centre in [0.0, 0.3, 1.0] {
                let gains = lcr_gains(f32::from(i8::try_from(pan).expect("small")) / 20.0, centre);
                assert!((power(&gains) - 1.0).abs() < 1e-6);
            }
        }
    }

    /// LCR at centre share 0 gives the stereo pan law bit for bit; at
    /// centre share 1 and pan 0 it plays from C alone.
    #[test]
    fn lcr_at_centre_share_zero_is_the_stereo_pan_law() {
        for step in -40..=40 {
            let pan = f32::from(i8::try_from(step).expect("small")) / 40.0;
            let gains = lcr_gains(pan, 0.0);
            let law = pan_gains(pan);
            assert_eq!(gains[0].to_bits(), law[0].to_bits());
            assert_eq!(gains[1].to_bits(), law[1].to_bits());
            assert_eq!(gains[2], 0.0);
        }
        alone(&lcr_gains(0.0, 1.0), BusFormat::Lcr, "C");
        alone(&lcr_gains(-1.0, 1.0), BusFormat::Lcr, "L");
        alone(&lcr_gains(1.0, 1.0), BusFormat::Lcr, "R");
    }

    /// A stereo source at the default position plays its L on L and its R
    /// on R exactly.
    #[test]
    fn a_stereo_source_at_the_default_lands_on_left_and_right() {
        for format in SURROUND {
            let [left, right] = source_gains(format, 0.0, Position::default(), true);
            alone(&left, format, "L");
            alone(&right, format, "R");
        }
    }

    /// Divergence 1 at C on 5.1 gives L, C and R equal power.
    #[test]
    fn full_divergence_spreads_to_the_neighbours() {
        let gains = position_gains(
            BusFormat::Surround51,
            Position {
                divergence: 1.0,
                ..Position::default()
            },
        );
        for gain in &gains[..3] {
            assert!((f64::from(*gain).powi(2) - 1.0 / 3.0).abs() < 1e-6);
        }
    }

    /// The fold is BS.775: C and each side channel at 0.7071, LFE dropped.
    #[test]
    fn the_fold_matches_bs775() {
        let frame = [0.5_f32, -0.25, 0.125, 1.0, 0.0625, -0.5];
        let [left, right] = fold_frame(BusFormat::Surround51, |k| frame[k]);
        assert_eq!(left, 0.5 + FOLD_GAIN * 0.125 + FOLD_GAIN * 0.0625);
        assert_eq!(right, -0.25 + FOLD_GAIN * 0.125 + FOLD_GAIN * -0.5);
        assert_eq!(FOLD_GAIN, pan_gains(0.0)[0]);
    }

    /// The groups of each format are its pairs and its single channels.
    #[test]
    fn groups_are_pairs_and_singles() {
        let groups: Vec<_> = BusFormat::Surround714.groups().collect();
        assert_eq!(groups, [0..2, 2..3, 3..4, 4..6, 6..8, 8..10, 10..12]);
        assert_eq!(BusFormat::Lcr.groups().collect::<Vec<_>>(), [0..2, 2..3]);
        assert_eq!(BusFormat::Mono.groups().count(), 1);
        for format in BusFormat::ALL {
            assert_eq!(BusFormat::from_code(format.code()), Some(format));
        }
    }

    /// A moving position panner computes its gains once per segment: at
    /// the segment's last frame they are exactly the gains of the values
    /// then, and half way through they are half way between.
    #[test]
    fn a_moving_panner_ramps_its_gains_per_segment() {
        let mut pan = SurroundPan::new(SampleRate::Hz48000, BusFormat::Surround51);
        let start = *pan.next_gains(false);
        pan.set_azimuth(30.0);
        let mut half = start;
        for frame in 1..=PAN_SEGMENT_FRAMES {
            let gains = *pan.next_gains(false);
            if frame == PAN_SEGMENT_FRAMES / 2 {
                half = gains;
            }
        }
        let end = pan.current(false);
        assert_eq!(pan.gains, end, "exact at the segment's end");
        assert!(!pan.settled(false), "the ramp goes on");
        for ((half, start), end) in half[0].iter().zip(start[0]).zip(end[0]) {
            assert!(
                (half - f32::midpoint(start, end)).abs() < 1e-6,
                "{half} {start} {end}"
            );
        }
    }

    /// The panner ramps over the 20 ms pan ramp and then holds its gains.
    #[test]
    fn the_panner_ramps_and_settles() {
        let mut pan = SurroundPan::new(SampleRate::Hz48000, BusFormat::Surround51);
        pan.next_gains(false);
        pan.set_azimuth(30.0);
        for _ in 0..959 {
            pan.next_gains(false);
        }
        assert!(!pan.settled(false));
        let gains = *pan.next_gains(false);
        assert!(pan.settled(false));
        alone(&gains[0], BusFormat::Surround51, "R");
    }

    /// The block fold (channel by channel) is bit for bit the frame fold of
    /// every format, with `-0`, NaN, a short channel and missing channels.
    #[test]
    fn the_block_fold_is_bit_identical_to_the_frame_fold() {
        let frames = 37_u16;
        let signal = |k: u16| -> Vec<f32> {
            (0..frames)
                .map(|n| match (n + k) % 11 {
                    0 => -0.0,
                    1 => f32::NAN,
                    2 => f32::MIN_POSITIVE / 2.0,
                    _ => (f32::from(n * 7 + k) * 0.21).sin() * if k == 0 { 0.0 } else { 1.0 },
                })
                .collect()
        };
        let all: Vec<Vec<f32>> = (0..12).map(signal).collect();
        for format in BusFormat::ALL {
            // Every channel, one short channel, and the last channels missing.
            let short = all[1][..20].to_vec();
            let mut sets: Vec<Vec<&[f32]>> = vec![all.iter().map(Vec::as_slice).collect()];
            sets.push(sets[0].clone());
            sets[1][1] = &short;
            sets.push(sets[0][..format.channels().saturating_sub(2).max(1)].to_vec());
            for channels in &sets {
                let channels = &channels[..channels.len().min(format.channels())];
                let mut left = vec![1.0; usize::from(frames)];
                let mut right = left.clone();
                fold(format, channels, &mut left, &mut right);
                for frame in 0..usize::from(frames) {
                    let [l, r] = fold_frame(format, |k| {
                        (channels.get(k))
                            .and_then(|channel| channel.get(frame))
                            .copied()
                            .unwrap_or(0.0)
                    });
                    assert_eq!(left[frame].to_bits(), l.to_bits(), "{format:?} {frame}");
                    assert_eq!(right[frame].to_bits(), r.to_bits(), "{format:?} {frame}");
                }
            }
        }
    }
}
