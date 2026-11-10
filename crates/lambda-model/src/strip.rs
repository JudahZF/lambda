//! Channels, buses, sends and the small enums that they use.

use lambda_dsp::Width;
use lambda_dsp::base::StereoMode;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::id::{BusId, ChannelId, FxId, StripRef};

/// Defines an enum that encodes as one of a set of numbers, for example a
/// bus profile as its input count.
macro_rules! number_enum {
    (
        $(#[$doc:meta])* $name:ident: $int:ident {
            $($(#[$vdoc:meta])* $variant:ident = $value:literal,)+
        }
    ) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $($(#[$vdoc])* $variant,)+
        }

        impl $name {
            /// Every value, smallest first.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The number that names the value on the wire.
            pub const fn get(self) -> $int {
                match self {
                    $(Self::$variant => $value,)+
                }
            }
        }

        impl<C> Encode<C> for $name {
            fn encode<W: Write>(
                &self,
                e: &mut Encoder<W>,
                _: &mut C,
            ) -> Result<(), encode::Error<W::Error>> {
                e.$int(self.get())?.ok()
            }
        }

        impl<'b, C> Decode<'b, C> for $name {
            fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
                let position = d.position();
                match d.$int()? {
                    $($value => Ok(Self::$variant),)+
                    other => Err(decode::Error::unknown_variant(i64::from(other)).at(position)),
                }
            }
        }
    };
}

pub(crate) use number_enum;

number_enum!(
    /// The number of insert positions of a channel, fixed at creation.
    /// CDDL `insert-count`.
    InsertCount: u8 {
        /// Four positions.
        Four = 4,
        /// Eight positions.
        Eight = 8,
    }
);

number_enum!(
    /// The input profile of a bus: the most mono connections that may feed
    /// it. A source adds one connection per channel of its width, so a
    /// stereo source counts 2. CDDL `bus-profile`.
    BusProfile: u16 {
        /// 32 connections.
        In32 = 32,
        /// 64 connections.
        In64 = 64,
        /// 128 connections.
        In128 = 128,
        /// 256 connections.
        In256 = 256,
    }
);

/// The number of audio channels of `width`: 1 or 2.
pub const fn channel_count(width: Width) -> u16 {
    match width {
        Width::Mono => 1,
        Width::Stereo => 2,
    }
}

/// The number of insert positions of every bus.
pub const BUS_INSERTS: usize = 4;

/// A strip colour, 8 bits per component. CDDL `colour`: `0xRRGGBB`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Colour {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl<C> Encode<C> for Colour {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u32(u32::from_be_bytes([0, self.r, self.g, self.b]))?.ok()
    }
}

impl<'b, C> Decode<'b, C> for Colour {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        match d.u32()?.to_be_bytes() {
            [0, r, g, b] => Ok(Self { r, g, b }),
            _ => Err(decode::Error::message("colour is above 0xffffff").at(position)),
        }
    }
}

/// Source A or source B of a channel. CDDL `source-side`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(index_only)]
pub enum SourceSide {
    /// Source A.
    #[default]
    #[n(0)]
    A,
    /// Source B.
    #[n(1)]
    B,
}

/// Where a send takes its signal from a strip. CDDL `tap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum Tap {
    /// Before the fader.
    #[n(0)]
    PreFader,
    /// After the fader and pan.
    #[n(1)]
    PostFader,
}

/// Where a bus takes its pre-fader sources on the sending strip. It holds
/// for every pre-fader send to the bus; a post-fader send is after the
/// fader. CDDL `pre-fader-point`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum PreFaderPoint {
    /// After the inserts (and the delay of a bus), before the mute.
    #[default]
    #[n(0)]
    AfterInserts,
    /// Before the inserts: the pre-insert tap of the sending strip. It has
    /// no insert latency; the compiler still aligns every source.
    #[n(1)]
    BeforeInserts,
}

/// The solo state of a strip. A soloed strip feeds the cue bus; solo never
/// changes the main mix. CDDL `solo`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum Solo {
    /// Not soloed.
    #[default]
    #[n(0)]
    Off,
    /// Pre-fader listen.
    #[n(1)]
    Pfl,
    /// After-fader listen.
    #[n(2)]
    Afl,
}

/// A bus preset. It sets the default name, the default send tap and the UI
/// placement only. Every bus has the same features. CDDL `bus-preset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum BusPreset {
    /// The main mix.
    #[n(0)]
    Main,
    /// An auxiliary mix, for example a monitor mix.
    #[n(1)]
    Aux,
    /// A group (subgroup).
    #[n(2)]
    Group,
    /// An FX return: a bus with a reverb or delay insert.
    #[n(3)]
    FxReturn,
    /// A matrix mix, usually fed by other buses.
    #[n(4)]
    Matrix,
}

impl BusPreset {
    /// The name of a new bus with this preset.
    pub const fn default_name(self) -> &'static str {
        match self {
            Self::Main => "Main",
            Self::Aux => "Aux",
            Self::Group => "Group",
            Self::FxReturn => "FX return",
            Self::Matrix => "Matrix",
        }
    }

    /// The tap of a new send to a bus with this preset.
    pub const fn default_tap(self) -> Tap {
        match self {
            Self::Aux => Tap::PreFader,
            Self::Main | Self::Group | Self::FxReturn | Self::Matrix => Tap::PostFader,
        }
    }
}

/// A send from a strip to a bus. A channel or a bus may send to a bus. CDDL
/// `send`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct BusSend {
    /// Key 0: the bus that receives the send.
    #[n(0)]
    pub bus: BusId,
    /// Key 1: the level in dB (see [`crate::range::SEND_DB`]).
    #[cbor(n(1), with = "crate::cbor::float")]
    pub level_db: f32,
    /// Key 2: pan or balance into the bus, -100 (left) to 100 (right).
    #[cbor(n(2), with = "crate::cbor::float")]
    pub pan: f32,
    /// Key 3: the tap point on the sending strip.
    #[n(3)]
    pub tap: Tap,
    /// Key 4: true if the send is on.
    #[n(4)]
    pub on: bool,
}

impl BusSend {
    /// A new send to `bus`: on, at 0 dB, centred.
    pub const fn new(bus: BusId, tap: Tap) -> Self {
        Self {
            bus,
            level_db: 0.0,
            pan: 0.0,
            tap,
            on: true,
        }
    }
}

/// A mono or stereo input strip. CDDL `channel`.
///
/// The base operations run in a fixed order: source A or B, trim, polarity,
/// stereo mode and width (stereo only), alignment delay, inserts, mute,
/// fader, pan or balance, sends. Pan places
/// a mono channel; on a stereo channel the same value is the balance.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Channel {
    /// Key 0: the ID.
    #[n(0)]
    pub id: ChannelId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the colour.
    #[n(2)]
    pub colour: Colour,
    /// Key 3: mono or stereo.
    #[cbor(n(3), with = "crate::cbor::width")]
    pub width: Width,
    /// Key 4: the insert positions in signal order, each empty or an FX
    /// instance. The count (4 or 8) is fixed at creation.
    #[n(4)]
    pub inserts: Vec<Option<FxId>>,
    /// Key 5: the active source.
    #[n(5)]
    pub source: SourceSide,
    /// Key 6: trim in dB.
    #[cbor(n(6), with = "crate::cbor::float")]
    pub trim_db: f32,
    /// Key 7: polarity invert. Index 0 is the left (or mono) channel, index
    /// 1 the right. A mono channel keeps index 1 false.
    #[n(7)]
    pub invert: [bool; 2],
    /// Key 8: alignment delay in milliseconds.
    #[cbor(n(8), with = "crate::cbor::float")]
    pub align_ms: f32,
    /// Key 9: true if muted.
    #[n(9)]
    pub mute: bool,
    /// Key 10: the fader in dB. `-inf` is off.
    #[cbor(n(10), with = "crate::cbor::float")]
    pub fader_db: f32,
    /// Key 11: pan or balance, -100 (left) to 100 (right).
    #[cbor(n(11), with = "crate::cbor::float")]
    pub pan: f32,
    /// Key 12: the sends, at most one per bus.
    #[n(12)]
    pub sends: Vec<BusSend>,
    /// Key 13: the solo state.
    #[n(13)]
    pub solo: Solo,
    /// Key 14: how a stereo channel reads its two input sides. A mono
    /// channel keeps L/R. Absent in the document while L/R.
    #[cbor(
        n(14),
        with = "crate::cbor::stereo_mode",
        skip_if = "crate::cbor::is_default"
    )]
    pub stereo_mode: StereoMode,
    /// Key 15: the stereo width in percent, 0 (mono) to 100: it scales the
    /// side signal. A mono channel keeps 100. Absent in the document while
    /// 100.
    #[cbor(n(15), with = "crate::cbor::full_width", has_nil)]
    pub stereo_width: f32,
}

impl Channel {
    /// Resets the values that only a stereo channel uses: right polarity,
    /// stereo mode and stereo width. An edit that makes a channel mono
    /// calls it, so the channel stays valid.
    pub fn reset_stereo_values(&mut self) {
        self.invert[1] = false;
        self.stereo_mode = StereoMode::LeftRight;
        self.stereo_width = 100.0;
    }

    /// A new channel with empty inserts, no sends and default values.
    pub fn new(id: ChannelId, name: impl Into<String>, width: Width, inserts: InsertCount) -> Self {
        Self {
            id,
            name: name.into(),
            colour: Colour::default(),
            width,
            inserts: vec![None; usize::from(inserts.get())],
            source: SourceSide::A,
            trim_db: 0.0,
            invert: [false; 2],
            align_ms: 0.0,
            mute: false,
            fader_db: 0.0,
            pan: 0.0,
            sends: Vec::new(),
            solo: Solo::Off,
            stereo_mode: StereoMode::LeftRight,
            stereo_width: 100.0,
        }
    }

    /// Sets every value that only a stereo channel uses back to its
    /// default. A change to mono calls it.
    pub fn clear_stereo_values(&mut self) {
        self.invert[1] = false;
        self.stereo_mode = StereoMode::LeftRight;
        self.stereo_width = 100.0;
    }
}

/// A mix bus. Every bus has the same features; the preset sets defaults
/// only. CDDL `bus`.
///
/// A bus sums the sends that target it, then runs trim, polarity, its
/// inserts, delay, mute, fader and pan or balance. Its own sends may feed other buses if the bus graph
/// has no cycle. The bus decides where its pre-fader sources are taken
/// ([`PreFaderPoint`]) and, if stereo, whether its post-fader sources
/// follow the sending strip's pan.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Bus {
    /// Key 0: the ID.
    #[n(0)]
    pub id: BusId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the colour.
    #[n(2)]
    pub colour: Colour,
    /// Key 3: the preset.
    #[n(3)]
    pub preset: BusPreset,
    /// Key 4: mono or stereo.
    #[cbor(n(4), with = "crate::cbor::width")]
    pub width: Width,
    /// Key 5: the input profile.
    #[n(5)]
    pub profile: BusProfile,
    /// Key 6: the insert positions in signal order. Always [`BUS_INSERTS`].
    #[n(6)]
    pub inserts: Vec<Option<FxId>>,
    /// Key 7: true if muted.
    #[n(7)]
    pub mute: bool,
    /// Key 8: the fader in dB. `-inf` is off.
    #[cbor(n(8), with = "crate::cbor::float")]
    pub fader_db: f32,
    /// Key 9: pan or balance, -100 (left) to 100 (right).
    #[cbor(n(9), with = "crate::cbor::float")]
    pub pan: f32,
    /// Key 10: the sends to other buses, at most one per bus.
    #[n(10)]
    pub sends: Vec<BusSend>,
    /// Key 11: the solo state.
    #[n(11)]
    pub solo: Solo,
    /// Key 12: where the pre-fader sources of this bus are taken. Absent
    /// in the document while after the inserts.
    #[cbor(n(12), skip_if = "crate::cbor::is_default")]
    pub pre_point: PreFaderPoint,
    /// Key 13: true if a post-fader source arrives through the sending
    /// strip's pan or balance; false if it arrives from before that pan,
    /// with only the send's pan. Stereo buses only; a mono bus keeps true.
    /// Absent in the document while true.
    #[cbor(n(13), with = "crate::cbor::default_true", has_nil)]
    pub follow_pan: bool,
    /// Key 14: trim of the summed sources in dB, before the inserts.
    /// Absent in the document while 0.
    #[cbor(
        n(14),
        with = "crate::cbor::float",
        skip_if = "crate::cbor::is_default"
    )]
    pub trim_db: f32,
    /// Key 15: polarity invert of the summed sources. Index 0 is the left
    /// (or mono) side, index 1 the right; a mono bus keeps index 1 false.
    /// Absent in the document while both are false.
    #[cbor(n(15), skip_if = "crate::cbor::is_default")]
    pub invert: [bool; 2],
    /// Key 16: delay in milliseconds, after the inserts and before the
    /// pre-fader tap: the operator's offset, not compensated. Absent in the
    /// document while 0.
    #[cbor(
        n(16),
        with = "crate::cbor::float",
        skip_if = "crate::cbor::is_default"
    )]
    pub delay_ms: f32,
}

impl Bus {
    /// Sets every value that only a stereo bus uses back to its default. A
    /// change to mono calls it.
    pub fn clear_stereo_values(&mut self) {
        self.invert[1] = false;
        self.follow_pan = true;
    }

    /// A new bus with the preset's name, empty inserts and default values.
    pub fn new(id: BusId, preset: BusPreset, width: Width, profile: BusProfile) -> Self {
        Self {
            id,
            name: preset.default_name().into(),
            colour: Colour::default(),
            preset,
            width,
            profile,
            inserts: vec![None; BUS_INSERTS],
            mute: false,
            fader_db: 0.0,
            pan: 0.0,
            sends: Vec::new(),
            solo: Solo::Off,
            pre_point: PreFaderPoint::AfterInserts,
            follow_pan: true,
            trim_db: 0.0,
            invert: [false; 2],
            delay_ms: 0.0,
        }
    }
}

/// The parts that channels and buses share.
pub trait Strip {
    /// The reference to this strip.
    fn strip_ref(&self) -> StripRef;
    /// Mono or stereo.
    fn width(&self) -> Width;
    /// The insert positions.
    fn inserts(&self) -> &[Option<FxId>];
    /// The insert positions, for change. The count is fixed.
    fn inserts_mut(&mut self) -> &mut [Option<FxId>];
    /// The sends.
    fn sends(&self) -> &[BusSend];
    /// The sends, for change.
    fn sends_mut(&mut self) -> &mut Vec<BusSend>;
    /// The operator name.
    fn name(&self) -> &str;
    /// The operator name, for change.
    fn name_mut(&mut self) -> &mut String;
    /// The colour.
    fn colour(&self) -> Colour;
    /// The colour, for change.
    fn colour_mut(&mut self) -> &mut Colour;
}

/// Implements [`Strip`] for a type with the shared fields.
macro_rules! impl_strip {
    ($ty:ident, $variant:ident) => {
        impl Strip for $ty {
            fn strip_ref(&self) -> StripRef {
                StripRef::$variant(self.id)
            }
            fn width(&self) -> Width {
                self.width
            }
            fn inserts(&self) -> &[Option<FxId>] {
                &self.inserts
            }
            fn inserts_mut(&mut self) -> &mut [Option<FxId>] {
                &mut self.inserts
            }
            fn sends(&self) -> &[BusSend] {
                &self.sends
            }
            fn sends_mut(&mut self) -> &mut Vec<BusSend> {
                &mut self.sends
            }
            fn name(&self) -> &str {
                &self.name
            }
            fn name_mut(&mut self) -> &mut String {
                &mut self.name
            }
            fn colour(&self) -> Colour {
                self.colour
            }
            fn colour_mut(&mut self) -> &mut Colour {
                &mut self.colour
            }
        }
    };
}

impl_strip!(Channel, Channel);
impl_strip!(Bus, Bus);
