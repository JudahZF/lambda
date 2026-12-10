//! Bus formats: the channels of each format and the position of a source
//! on a surround bus. The contract is `spec/dsp/base.md`, "Bus formats".

use std::ops::Range;

use crate::Width;

/// The most channels of a bus: 7.1.4.
pub const MAX_BUS_CHANNELS: usize = 12;

/// The default spread of a stereo source, in degrees: its sides land on L
/// and R.
pub const DEFAULT_SPREAD_DEG: f32 = 30.0;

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
