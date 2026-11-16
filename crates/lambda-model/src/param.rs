//! Parameters: typed references to one value, values, ranges and parameter
//! sets.
//!
//! A parameter set changes one value and needs no admission. The engine
//! applies it at the next block, with an optional ramp.

use std::ops::RangeInclusive;

use lambda_dsp::base::StereoMode;
use lambda_dsp::generator::GeneratorKind;
use lambda_dsp::{BusFormat, ParamDesc, ParamId, ParamKind, Width};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::fx::PluginParamId;
use crate::id::{BusId, ChannelId, DcaId, FxId, MuteGroupId, StripRef};
use crate::show::{CueBus, Show};
use crate::signals::{GeneratorParam, TalkbackParam};
use crate::strip::{Position, Solo, SourceSide, Tap};

/// The value ranges of the base strip, sends and the cue bus. The model
/// owns these ranges; FX ranges come from the `lambda-dsp` catalogue.
pub mod range {
    use std::ops::RangeInclusive;

    /// Channel and bus trim, dB.
    pub const TRIM_DB: RangeInclusive<f32> = -24.0..=24.0;
    /// Channel alignment delay, ms. An engine runs up to the maximum in its
    /// capabilities and clamps a larger value; the Qubit role runs 10 ms.
    pub const ALIGN_MS: RangeInclusive<f32> = 0.0..=340.0;
    /// Bus delay, ms.
    pub const BUS_DELAY_MS: RangeInclusive<f32> = 0.0..=680.0;
    /// Stereo mode code of a stereo channel, a whole number (see
    /// `StereoMode::code`).
    pub const STEREO_MODE: RangeInclusive<f32> = 0.0..=5.0;
    /// Stereo width of a stereo channel, percent.
    pub const STEREO_WIDTH: RangeInclusive<f32> = 0.0..=100.0;
    /// Channel and bus fader, dB. `-inf` is off.
    pub const FADER_DB: RangeInclusive<f32> = f32::NEG_INFINITY..=10.0;
    /// Pan or balance, -100 (left) to 100 (right).
    pub const PAN: RangeInclusive<f32> = -100.0..=100.0;
    /// Send level, dB. `-inf` is off.
    pub const SEND_DB: RangeInclusive<f32> = f32::NEG_INFINITY..=10.0;
    /// Cue bus level, dB. `-inf` is off.
    pub const CUE_DB: RangeInclusive<f32> = f32::NEG_INFINITY..=10.0;
    /// A normalized plug-in parameter value.
    pub const NORMALIZED: RangeInclusive<f32> = 0.0..=1.0;
    /// Cue bus dim level, dB.
    pub const DIM_DB: RangeInclusive<f32> = -40.0..=0.0;
    /// The default cue bus dim level, dB.
    pub const DIM_DEFAULT_DB: f32 = -20.0;
    /// Cue bus PFL trim, dB.
    pub const PFL_TRIM_DB: RangeInclusive<f32> = -24.0..=0.0;
    /// Signal generator frequency, Hz.
    pub const GENERATOR_HZ: RangeInclusive<f32> =
        lambda_dsp::generator::MIN_FREQ_HZ..=lambda_dsp::generator::MAX_FREQ_HZ;
    /// Signal generator level, dBFS: the sine peak, the noise RMS. At the
    /// top no kind reaches full scale.
    pub const GENERATOR_DB: RangeInclusive<f32> =
        lambda_dsp::generator::MIN_LEVEL_DB..=lambda_dsp::generator::MAX_LEVEL_DB;
    /// Talkback level, dB. `-inf` is off.
    pub const TALKBACK_DB: RangeInclusive<f32> = f32::NEG_INFINITY..=10.0;
    /// Azimuth of a position, degrees: 0 at the front, positive to the
    /// right.
    pub const AZIMUTH: RangeInclusive<f32> = -180.0..=180.0;
    /// Elevation of a position, degrees.
    pub const ELEVATION: RangeInclusive<f32> = 0.0..=90.0;
    /// Divergence and centre share of a position, percent.
    pub const SHARE: RangeInclusive<f32> = 0.0..=100.0;
    /// Spread of a stereo source, degrees.
    pub const SPREAD: RangeInclusive<f32> = 0.0..=90.0;
    /// Distance of a renderer object, normalised: 0 at the centre, 1 at
    /// the renderer's own reference distance.
    pub const DISTANCE: RangeInclusive<f32> = 0.0..=1.0;
}

/// A parameter of a channel's base strip. CDDL `channel-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum ChannelParam {
    /// The active source, A or B.
    #[n(0)]
    Source,
    /// Trim.
    #[n(1)]
    Trim,
    /// Polarity invert of the left (or mono) channel.
    #[n(2)]
    InvertLeft,
    /// Polarity invert of the right channel. Stereo only.
    #[n(3)]
    InvertRight,
    /// Alignment delay.
    #[n(4)]
    Align,
    /// Mute.
    #[n(5)]
    Mute,
    /// Fader.
    #[n(6)]
    Fader,
    /// Pan or balance.
    #[n(7)]
    Pan,
    /// The stereo mode, by its code as a whole number. Stereo only.
    #[n(8)]
    StereoMode,
    /// The stereo width, percent. Stereo only.
    #[n(9)]
    StereoWidth,
    /// The azimuth of the position, for sends to a surround bus and for a
    /// renderer object.
    #[n(10)]
    Azimuth,
    /// The elevation of the position.
    #[n(11)]
    Elevation,
    /// The divergence of the position.
    #[n(12)]
    Divergence,
    /// The centre share of the position (also the LCR control with pan).
    #[n(13)]
    CentreShare,
    /// The spread of the position: a stereo source's half-angle.
    #[n(14)]
    Spread,
    /// The distance of the channel's renderer object. Only a channel that
    /// names an object has it.
    #[n(35)]
    Distance,
}

/// A parameter of a bus's base strip. CDDL `bus-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum BusParam {
    /// Mute.
    #[n(0)]
    Mute,
    /// Fader.
    #[n(1)]
    Fader,
    /// Pan or balance.
    #[n(2)]
    Pan,
    /// Trim of the summed sources.
    #[n(3)]
    Trim,
    /// Polarity invert of the left (or mono) side.
    #[n(4)]
    InvertLeft,
    /// Polarity invert of the right side. Stereo only.
    #[n(5)]
    InvertRight,
    /// Delay, after the inserts.
    #[n(6)]
    Delay,
    /// True if a post-fader source arrives through the sending strip's
    /// pan and position. Stereo and surround buses only.
    #[n(7)]
    FollowPan,
}

/// A parameter of a send. CDDL `send-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum SendParam {
    /// Level.
    #[n(0)]
    Level,
    /// Pan or balance into the bus.
    #[n(1)]
    Pan,
    /// Tap point.
    #[n(2)]
    Tap,
    /// On or off.
    #[n(3)]
    On,
    /// The azimuth of the send's own position. A send to a surround bus
    /// only.
    #[n(4)]
    Azimuth,
    /// The elevation of the send's own position. Surround only.
    #[n(5)]
    Elevation,
    /// The divergence of the send's own position. Surround only.
    #[n(6)]
    Divergence,
    /// The centre share of the send's own position. Surround only.
    #[n(7)]
    CentreShare,
    /// The spread of the send's own position. Surround only.
    #[n(8)]
    Spread,
    /// The LFE level. A send to a format with LFE only.
    #[n(9)]
    Lfe,
}

/// A monitor parameter of the cue bus. Scenes do not store them. CDDL
/// `cue-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum CueParam {
    /// Dim on or off.
    #[n(0)]
    Dim,
    /// The dim level.
    #[n(1)]
    DimLevel,
    /// Mono on or off.
    #[n(2)]
    Mono,
    /// The PFL trim.
    #[n(3)]
    PflTrim,
}

/// A typed reference to one value of a show. CDDL `param-ref`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum ParamRef {
    /// A base parameter of a channel.
    #[n(0)]
    Channel(#[n(0)] ChannelId, #[n(1)] ChannelParam),
    /// A base parameter of a bus.
    #[n(1)]
    Bus(#[n(0)] BusId, #[n(1)] BusParam),
    /// A parameter of the send from a strip to a bus.
    #[n(2)]
    Send {
        /// The sending strip.
        #[n(0)]
        from: StripRef,
        /// The bus that receives the send.
        #[n(1)]
        to: BusId,
        /// The parameter.
        #[n(2)]
        param: SendParam,
    },
    /// A parameter of an FX instance, by catalogue parameter ID.
    #[n(3)]
    Fx(
        #[n(0)] FxId,
        #[cbor(n(1), with = "crate::cbor::param_id")] ParamId,
    ),
    /// The bypass of an FX instance.
    #[n(4)]
    FxBypass(#[n(0)] FxId),
    /// The solo state of a strip (a cue bus parameter).
    #[n(5)]
    Solo(#[n(0)] StripRef),
    /// The level of the cue bus.
    #[n(6)]
    CueLevel,
    /// A parameter of a plug-in instance, by VST3 parameter ID. The value
    /// is normalized, 0 to 1. Any ID is valid: the model does not hold the
    /// plug-in's parameter list.
    #[n(7)]
    Plugin(#[n(0)] FxId, #[n(1)] PluginParamId),
    /// The fader of a DCA group.
    #[n(8)]
    DcaFader(#[n(0)] DcaId),
    /// The mute of a DCA group.
    #[n(9)]
    DcaMute(#[n(0)] DcaId),
    /// The switch of a mute group.
    #[n(10)]
    MuteGroup(#[n(0)] MuteGroupId),
    /// A monitor parameter of the cue bus.
    #[n(11)]
    Cue(#[n(0)] CueParam),
    /// A parameter of the signal generator. Scenes do not store it.
    #[n(12)]
    Generator(#[n(0)] GeneratorParam),
    /// A parameter of talkback. Scenes do not store it.
    #[n(13)]
    Talkback(#[n(0)] TalkbackParam),
}

/// A parameter group, for scene scope and recall safes. CDDL
/// `param-group`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum ParamGroup {
    /// Active source, trim, polarity and alignment delay of a channel; trim,
    /// polarity and delay of a bus.
    #[n(0)]
    Input,
    /// FX parameters and FX bypass.
    #[n(1)]
    Inserts,
    /// Fader and mute.
    #[n(2)]
    FaderMute,
    /// Send level, pan, tap and on, and the follow pan of a stereo bus.
    #[n(3)]
    Sends,
    /// Pan or balance.
    #[n(4)]
    Pan,
    /// DCA fader and mute, and the mute group switches. They belong to no
    /// strip: only a scope rule for every strip holds them.
    #[n(5)]
    Groups,
    /// The gain and pad of every preamp (`Scene::preamps`). They belong to
    /// no strip: only a scope rule for every strip holds them. Phantom
    /// power and the high-pass filter are in no group.
    #[n(6)]
    Preamps,
}

impl ParamGroup {
    /// Every group.
    pub const ALL: [Self; 7] = [
        Self::Input,
        Self::Inserts,
        Self::FaderMute,
        Self::Sends,
        Self::Pan,
        Self::Groups,
        Self::Preamps,
    ];
}

impl ParamRef {
    /// The FX instance that holds the parameter: its bypass, a catalogue
    /// parameter or a plug-in value. `None` for every other parameter.
    pub const fn fx(&self) -> Option<FxId> {
        match *self {
            Self::Fx(fx, _) | Self::FxBypass(fx) | Self::Plugin(fx, _) => Some(fx),
            _ => None,
        }
    }

    /// The group of the parameter, or `None` for a parameter that scenes do
    /// not store (solo, the cue bus, the generator and talkback).
    pub const fn group(&self) -> Option<ParamGroup> {
        Some(match self {
            Self::Channel(
                _,
                ChannelParam::Source
                | ChannelParam::Trim
                | ChannelParam::InvertLeft
                | ChannelParam::InvertRight
                | ChannelParam::StereoMode
                | ChannelParam::StereoWidth
                | ChannelParam::Align,
            )
            | Self::Bus(
                _,
                BusParam::Trim | BusParam::InvertLeft | BusParam::InvertRight | BusParam::Delay,
            ) => ParamGroup::Input,
            Self::Channel(_, ChannelParam::Mute | ChannelParam::Fader)
            | Self::Bus(_, BusParam::Mute | BusParam::Fader) => ParamGroup::FaderMute,
            Self::Channel(
                _,
                ChannelParam::Pan
                | ChannelParam::Azimuth
                | ChannelParam::Elevation
                | ChannelParam::Divergence
                | ChannelParam::CentreShare
                | ChannelParam::Spread
                | ChannelParam::Distance,
            )
            | Self::Bus(_, BusParam::Pan) => ParamGroup::Pan,
            Self::Send { .. } | Self::Bus(_, BusParam::FollowPan) => ParamGroup::Sends,
            Self::Fx(..) | Self::FxBypass(_) | Self::Plugin(..) => ParamGroup::Inserts,
            Self::DcaFader(_) | Self::DcaMute(_) | Self::MuteGroup(_) => ParamGroup::Groups,
            Self::Solo(_)
            | Self::CueLevel
            | Self::Cue(_)
            | Self::Generator(_)
            | Self::Talkback(_) => return None,
        })
    }
}

/// A parameter value. CDDL `param-value`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum ParamValue {
    /// A number: a level, time, pan or FX parameter. FX toggles and choices
    /// are whole numbers.
    #[n(0)]
    Number(#[cbor(n(0), with = "crate::cbor::float")] f32),
    /// On or off: mute, polarity invert, send on, FX bypass.
    #[n(1)]
    Switch(#[n(0)] bool),
    /// A channel's active source.
    #[n(2)]
    Source(#[n(0)] SourceSide),
    /// A send tap.
    #[n(3)]
    Tap(#[n(0)] Tap),
    /// A solo state.
    #[n(4)]
    Solo(#[n(0)] Solo),
}

/// The values that a parameter accepts.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueSpec {
    /// A number in `range`. `whole` numbers only for FX toggles and
    /// choices. Only a number that is not `whole` can ramp.
    Number {
        /// The accepted range. Its start may be `-inf`.
        range: RangeInclusive<f32>,
        /// True if only whole numbers are valid.
        whole: bool,
    },
    /// A [`ParamValue::Switch`].
    Switch,
    /// A [`ParamValue::Source`].
    Source,
    /// A [`ParamValue::Tap`].
    Tap,
    /// A [`ParamValue::Solo`].
    Solo,
}

impl ValueSpec {
    const fn number(range: RangeInclusive<f32>) -> Self {
        Self::Number {
            range,
            whole: false,
        }
    }

    /// True if a set of this parameter may ramp.
    pub const fn can_ramp(&self) -> bool {
        matches!(self, Self::Number { whole: false, .. })
    }

    /// The values of an FX parameter, from its catalogue descriptor.
    pub fn fx(desc: &ParamDesc) -> Self {
        Self::Number {
            range: desc.min..=desc.max,
            whole: !matches!(desc.kind, ParamKind::Continuous),
        }
    }

    /// True if the parameter accepts `value`.
    pub fn accepts(&self, value: ParamValue) -> bool {
        match (self, value) {
            (Self::Number { range, whole }, ParamValue::Number(number)) => {
                range.contains(&number) && (!whole || number.fract() == 0.0)
            }
            (Self::Switch, ParamValue::Switch(_))
            | (Self::Source, ParamValue::Source(_))
            | (Self::Tap, ParamValue::Tap(_))
            | (Self::Solo, ParamValue::Solo(_)) => true,
            _ => false,
        }
    }

    /// Checks `value` for the parameter `target`.
    ///
    /// # Errors
    ///
    /// [`ModelError::OutOfRange`] for a number that the parameter does not
    /// accept, else [`ModelError::WrongValueKind`].
    pub fn check(&self, target: ParamRef, value: ParamValue) -> Result<(), ModelError> {
        match value {
            _ if self.accepts(value) => Ok(()),
            ParamValue::Number(number) if matches!(self, Self::Number { .. }) => {
                Err(ModelError::OutOfRange {
                    target,
                    value: number,
                })
            }
            _ => Err(ModelError::WrongValueKind(target)),
        }
    }
}

/// The current value of a cue bus monitor parameter and the values that it
/// accepts.
fn cue_param(cue: &CueBus, param: CueParam) -> (ParamValue, ValueSpec) {
    use ParamValue::{Number, Switch};
    match param {
        CueParam::Dim => (Switch(cue.dim), ValueSpec::Switch),
        CueParam::DimLevel => (Number(cue.dim_db), ValueSpec::number(range::DIM_DB)),
        CueParam::Mono => (Switch(cue.mono), ValueSpec::Switch),
        CueParam::PflTrim => (
            Number(cue.pfl_trim_db),
            ValueSpec::number(range::PFL_TRIM_DB),
        ),
    }
}

/// The current value of a position parameter (one of the position values
/// of [`ChannelParam`]) and the values that it accepts. Any other
/// parameter reads as the azimuth.
fn position_param(position: &Position, param: ChannelParam) -> (ParamValue, ValueSpec) {
    let (value, range) = match param {
        ChannelParam::Elevation => (position.elevation, range::ELEVATION),
        ChannelParam::Divergence => (position.divergence, range::SHARE),
        ChannelParam::CentreShare => (position.centre, range::SHARE),
        ChannelParam::Spread => (position.spread, range::SPREAD),
        _ => (position.azimuth, range::AZIMUTH),
    };
    (ParamValue::Number(value), ValueSpec::number(range))
}

/// The place of a position parameter, as [`position_param`].
fn position_slot(position: &mut Position, param: ChannelParam) -> &mut f32 {
    match param {
        ChannelParam::Elevation => &mut position.elevation,
        ChannelParam::Divergence => &mut position.divergence,
        ChannelParam::CentreShare => &mut position.centre,
        ChannelParam::Spread => &mut position.spread,
        _ => &mut position.azimuth,
    }
}

/// The position parameters of a send, as the channel parameter of the same
/// value. `None` for the other send parameters.
pub const fn send_position(param: SendParam) -> Option<ChannelParam> {
    Some(match param {
        SendParam::Azimuth => ChannelParam::Azimuth,
        SendParam::Elevation => ChannelParam::Elevation,
        SendParam::Divergence => ChannelParam::Divergence,
        SendParam::CentreShare => ChannelParam::CentreShare,
        SendParam::Spread => ChannelParam::Spread,
        SendParam::Level | SendParam::Pan | SendParam::Tap | SendParam::On | SendParam::Lfe => {
            return None;
        }
    })
}

/// The position parameters of a channel, in order.
pub const POSITION_PARAMS: [ChannelParam; 5] = [
    ChannelParam::Azimuth,
    ChannelParam::Elevation,
    ChannelParam::Divergence,
    ChannelParam::CentreShare,
    ChannelParam::Spread,
];

/// The largest ramp time, in milliseconds: 10 minutes.
pub const MAX_RAMP_MS: u32 = 600_000;

/// A ramp time in milliseconds, 0 to [`MAX_RAMP_MS`]. CDDL `ramp`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ramp(u32);

impl Ramp {
    /// No ramp: the value jumps (after the kernel's own smoothing).
    pub const ZERO: Self = Self(0);

    /// A ramp of `ms` milliseconds, or `None` above [`MAX_RAMP_MS`].
    pub const fn from_ms(ms: u32) -> Option<Self> {
        if ms <= MAX_RAMP_MS {
            Some(Self(ms))
        } else {
            None
        }
    }

    /// The ramp time in milliseconds.
    pub const fn ms(self) -> u32 {
        self.0
    }
}

impl<C> Encode<C> for Ramp {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u32(self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for Ramp {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        Self::from_ms(d.u32()?)
            .ok_or_else(|| decode::Error::message("ramp is above the maximum").at(position))
    }
}

/// A parameter set: one value, with an optional ramp. CDDL `param-set`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ParamSet {
    /// Key 0: the parameter.
    #[n(0)]
    pub target: ParamRef,
    /// Key 1: the new value.
    #[n(1)]
    pub value: ParamValue,
    /// Key 2: the ramp. Absent: the engine's default smoothing. Only a
    /// number that is not whole may ramp.
    #[n(2)]
    pub ramp: Option<Ramp>,
}

/// A mutable place that holds one value.
enum Slot<'a> {
    Number(&'a mut f32),
    /// A stereo mode, set by its code.
    Mode(&'a mut StereoMode),
    /// A generator kind, set by its code.
    Kind(&'a mut GeneratorKind),
    Switch(&'a mut bool),
    Source(&'a mut SourceSide),
    Tap(&'a mut Tap),
    Solo(&'a mut Solo),
}

impl Show {
    /// The current value of `target` and the values that it accepts.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] when the object does not exist, and
    /// [`ModelError::NoSuchParam`] when the object has no such parameter.
    pub fn param(&self, target: &ParamRef) -> Result<(ParamValue, ValueSpec), ModelError> {
        use ParamValue::{Number, Switch};
        let no_param = || ModelError::NoSuchParam(*target);
        Ok(match *target {
            ParamRef::Channel(id, param) => self
                .channel_param(self.channel(id)?, param)
                .ok_or_else(no_param)?,
            ParamRef::Bus(id, param) => {
                let bus = self.bus(id)?;
                match param {
                    BusParam::Mute => (Switch(bus.mute), ValueSpec::Switch),
                    BusParam::Fader => (Number(bus.fader_db), ValueSpec::number(range::FADER_DB)),
                    BusParam::Pan => (Number(bus.pan), ValueSpec::number(range::PAN)),
                    BusParam::Trim => (Number(bus.trim_db), ValueSpec::number(range::TRIM_DB)),
                    BusParam::InvertLeft => (Switch(bus.invert[0]), ValueSpec::Switch),
                    BusParam::InvertRight if bus.format == BusFormat::Stereo => {
                        (Switch(bus.invert[1]), ValueSpec::Switch)
                    }
                    BusParam::Delay => {
                        (Number(bus.delay_ms), ValueSpec::number(range::BUS_DELAY_MS))
                    }
                    BusParam::FollowPan if bus.format != BusFormat::Mono => {
                        (Switch(bus.follow_pan), ValueSpec::Switch)
                    }
                    BusParam::InvertRight | BusParam::FollowPan => return Err(no_param()),
                }
            }
            ParamRef::Send { from, to, param } => {
                let send = self
                    .strip(from)?
                    .sends()
                    .iter()
                    .find(|send| send.bus == to)
                    .ok_or(ModelError::NoSuchSend { from, to })?;
                let format = self.bus(to)?.format;
                match param {
                    SendParam::Level => (Number(send.level_db), ValueSpec::number(range::SEND_DB)),
                    SendParam::Pan => (Number(send.pan), ValueSpec::number(range::PAN)),
                    SendParam::Tap => (ParamValue::Tap(send.tap), ValueSpec::Tap),
                    SendParam::On => (Switch(send.on), ValueSpec::Switch),
                    SendParam::Lfe if format.lfe().is_some() => {
                        (Number(send.lfe_db), ValueSpec::number(range::SEND_DB))
                    }
                    SendParam::Lfe => return Err(no_param()),
                    _ if !format.is_surround() => return Err(no_param()),
                    SendParam::Azimuth => position_param(&send.position, ChannelParam::Azimuth),
                    SendParam::Elevation => position_param(&send.position, ChannelParam::Elevation),
                    SendParam::Divergence => {
                        position_param(&send.position, ChannelParam::Divergence)
                    }
                    SendParam::CentreShare => {
                        position_param(&send.position, ChannelParam::CentreShare)
                    }
                    SendParam::Spread => position_param(&send.position, ChannelParam::Spread),
                }
            }
            ParamRef::Fx(id, param) => {
                let fx = self.fx(id)?;
                let desc = fx
                    .kind
                    .params()
                    .iter()
                    .find(|desc| desc.id == param)
                    .ok_or_else(no_param)?;
                (Number(fx.params.value(desc)), ValueSpec::fx(desc))
            }
            ParamRef::FxBypass(id) => (Switch(self.fx(id)?.bypass), ValueSpec::Switch),
            ParamRef::Plugin(id, param) => {
                let plugin = self.fx(id)?.plugin.as_ref().ok_or_else(no_param)?;
                let value = plugin.values.0.get(&param).copied().unwrap_or(0.0);
                (Number(value), ValueSpec::number(range::NORMALIZED))
            }
            ParamRef::Solo(strip) => {
                let solo = match strip {
                    StripRef::Channel(id) => self.channel(id)?.solo,
                    StripRef::Bus(id) => self.bus(id)?.solo,
                };
                (ParamValue::Solo(solo), ValueSpec::Solo)
            }
            ParamRef::CueLevel => (Number(self.cue.level_db), ValueSpec::number(range::CUE_DB)),
            ParamRef::DcaFader(_) | ParamRef::DcaMute(_) | ParamRef::MuteGroup(_) => {
                self.group_param(target)?
            }
            ParamRef::Cue(param) => cue_param(&self.cue, param),
            ParamRef::Generator(_) | ParamRef::Talkback(_) => self.signal_param(target)?,
        })
    }

    /// The current value of a parameter of channel `ch` and the values
    /// that it accepts, or `None` if the channel does not have it.
    fn channel_param(
        &self,
        ch: &crate::strip::Channel,
        param: ChannelParam,
    ) -> Option<(ParamValue, ValueSpec)> {
        use ParamValue::{Number, Switch};
        Some(match param {
            ChannelParam::Source => (ParamValue::Source(ch.source), ValueSpec::Source),
            ChannelParam::Trim => (Number(ch.trim_db), ValueSpec::number(range::TRIM_DB)),
            ChannelParam::InvertLeft => (Switch(ch.invert[0]), ValueSpec::Switch),
            ChannelParam::InvertRight if ch.width == Width::Stereo => {
                (Switch(ch.invert[1]), ValueSpec::Switch)
            }
            ChannelParam::StereoMode if ch.width == Width::Stereo => (
                Number(f32::from(ch.stereo_mode.code())),
                ValueSpec::Number {
                    range: range::STEREO_MODE,
                    whole: true,
                },
            ),
            ChannelParam::StereoWidth if ch.width == Width::Stereo => (
                Number(ch.stereo_width),
                ValueSpec::number(range::STEREO_WIDTH),
            ),
            ChannelParam::Align => (Number(ch.align_ms), ValueSpec::number(range::ALIGN_MS)),
            ChannelParam::Mute => (Switch(ch.mute), ValueSpec::Switch),
            ChannelParam::Fader => (Number(ch.fader_db), ValueSpec::number(range::FADER_DB)),
            ChannelParam::Pan => (Number(ch.pan), ValueSpec::number(range::PAN)),
            ChannelParam::Azimuth
            | ChannelParam::Elevation
            | ChannelParam::Divergence
            | ChannelParam::CentreShare
            | ChannelParam::Spread
                if self.has_position(ch) =>
            {
                position_param(&ch.position, param)
            }
            ChannelParam::Distance => (
                Number(ch.object?.distance),
                ValueSpec::number(range::DISTANCE),
            ),
            ChannelParam::InvertRight
            | ChannelParam::StereoMode
            | ChannelParam::StereoWidth
            | ChannelParam::Azimuth
            | ChannelParam::Elevation
            | ChannelParam::Divergence
            | ChannelParam::CentreShare
            | ChannelParam::Spread => return None,
        })
    }

    /// Applies parameter sets in order. Either all apply or none: the show
    /// is unchanged on error.
    ///
    /// # Errors
    ///
    /// The error of the first set that [`Show::check_set`] rejects.
    pub fn apply_sets(&mut self, sets: &[ParamSet]) -> Result<(), ModelError> {
        sets.iter().try_for_each(|set| self.check_set(set))?;
        for set in sets {
            self.write(&set.target, set.value);
        }
        Ok(())
    }

    /// Checks one parameter set against this show: the target exists, the
    /// value has the right kind and range, and only a continuous number has
    /// a ramp.
    ///
    /// # Errors
    ///
    /// The errors of [`Show::param`] and [`ValueSpec::check`], and
    /// [`ModelError::RampNotAllowed`].
    pub fn check_set(&self, set: &ParamSet) -> Result<(), ModelError> {
        let (_, spec) = self.param(&set.target)?;
        spec.check(set.target, set.value)?;
        if set.ramp.is_some() && !spec.can_ramp() {
            return Err(ModelError::RampNotAllowed(set.target));
        }
        Ok(())
    }

    /// Every parameter of `strip` in a fixed order: base parameters, sends,
    /// then the FX in insert order (bypass, then catalogue parameters, or
    /// the plug-in values that the show holds), then solo. Empty if the
    /// strip does not exist.
    pub fn strip_params(&self, strip: StripRef) -> Vec<ParamRef> {
        let mut params = Vec::new();
        let Ok(view) = self.strip(strip) else {
            return params;
        };
        match strip {
            StripRef::Channel(id) => {
                let mut base = vec![
                    ChannelParam::Source,
                    ChannelParam::Trim,
                    ChannelParam::InvertLeft,
                ];
                if view.width() == Width::Stereo {
                    base.extend([
                        ChannelParam::InvertRight,
                        ChannelParam::StereoMode,
                        ChannelParam::StereoWidth,
                    ]);
                }
                base.extend([
                    ChannelParam::Align,
                    ChannelParam::Mute,
                    ChannelParam::Fader,
                    ChannelParam::Pan,
                ]);
                let ch = self.channel(id).ok();
                if ch.is_some_and(|ch| self.has_position(ch)) {
                    base.extend(POSITION_PARAMS);
                }
                if ch.is_some_and(|ch| ch.object.is_some()) {
                    base.push(ChannelParam::Distance);
                }
                params.extend(base.into_iter().map(|p| ParamRef::Channel(id, p)));
            }
            StripRef::Bus(id) => {
                let format = view.format();
                let mut base = vec![BusParam::Trim, BusParam::InvertLeft];
                if format == BusFormat::Stereo {
                    base.push(BusParam::InvertRight);
                }
                base.extend([
                    BusParam::Delay,
                    BusParam::Mute,
                    BusParam::Fader,
                    BusParam::Pan,
                ]);
                if format != BusFormat::Mono {
                    base.push(BusParam::FollowPan);
                }
                params.extend(base.into_iter().map(|p| ParamRef::Bus(id, p)));
            }
        }
        for send in view.sends() {
            let format = self.bus(send.bus).map_or(BusFormat::Mono, |bus| bus.format);
            let mut send_params = vec![
                SendParam::Level,
                SendParam::Pan,
                SendParam::Tap,
                SendParam::On,
            ];
            if format.is_surround() {
                send_params.extend([
                    SendParam::Azimuth,
                    SendParam::Elevation,
                    SendParam::Divergence,
                    SendParam::CentreShare,
                    SendParam::Spread,
                ]);
            }
            if format.lfe().is_some() {
                send_params.push(SendParam::Lfe);
            }
            params.extend(send_params.into_iter().map(|param| ParamRef::Send {
                from: strip,
                to: send.bus,
                param,
            }));
        }
        for fx in view.inserts().iter().flatten() {
            params.push(ParamRef::FxBypass(*fx));
            if let Ok(instance) = self.fx(*fx) {
                params.extend(
                    instance
                        .kind
                        .params()
                        .iter()
                        .map(|desc| ParamRef::Fx(*fx, desc.id)),
                );
                if let Some(plugin) = &instance.plugin {
                    params.extend(plugin.values.0.keys().map(|id| ParamRef::Plugin(*fx, *id)));
                }
            }
        }
        params.push(ParamRef::Solo(strip));
        params
    }

    /// True if one of `sends` feeds a surround bus: then the sending
    /// channel has the position parameters (see also [`Show::has_position`]).
    pub fn sends_to_surround(&self, sends: &[crate::strip::BusSend]) -> bool {
        sends
            .iter()
            .any(|send| self.bus(send.bus).is_ok_and(|bus| bus.format.is_surround()))
    }

    /// The parameters of the groups in a fixed order: each DCA group's fader
    /// and mute, then each mute group's switch, in show order.
    pub fn group_params(&self) -> Vec<ParamRef> {
        let dcas = (self.dcas.iter())
            .flat_map(|dca| [ParamRef::DcaFader(dca.id), ParamRef::DcaMute(dca.id)]);
        let groups = (self.mute_groups.iter()).map(|group| ParamRef::MuteGroup(group.id));
        dcas.chain(groups).collect()
    }

    /// The strip that holds the parameter `target`, or `None` for the cue
    /// bus, a group, the generator, talkback and an FX instance that no
    /// strip holds.
    pub fn owner(&self, target: &ParamRef) -> Option<StripRef> {
        match *target {
            ParamRef::Channel(id, _) => Some(StripRef::Channel(id)),
            ParamRef::Bus(id, _) => Some(StripRef::Bus(id)),
            ParamRef::Send { from, .. } | ParamRef::Solo(from) => Some(from),
            ParamRef::Fx(fx, _) | ParamRef::FxBypass(fx) | ParamRef::Plugin(fx, _) => {
                self.fx_owner(fx)
            }
            ParamRef::CueLevel
            | ParamRef::Cue(_)
            | ParamRef::Generator(_)
            | ParamRef::Talkback(_)
            | ParamRef::DcaFader(_)
            | ParamRef::DcaMute(_)
            | ParamRef::MuteGroup(_) => None,
        }
    }

    /// Writes a checked value. A value of the wrong kind is ignored;
    /// [`Show::check_set`] rules that out.
    fn write(&mut self, target: &ParamRef, value: ParamValue) {
        match (self.slot(target), value) {
            (Some(Slot::Number(slot)), ParamValue::Number(v)) => *slot = v,
            (Some(Slot::Mode(slot)), ParamValue::Number(v)) => {
                if let Some(mode) = StereoMode::from_number(v) {
                    *slot = mode;
                }
            }
            (Some(Slot::Kind(slot)), ParamValue::Number(v)) => {
                if let Some(kind) = GeneratorKind::from_number(v) {
                    *slot = kind;
                }
            }
            (Some(Slot::Switch(slot)), ParamValue::Switch(v)) => *slot = v,
            (Some(Slot::Source(slot)), ParamValue::Source(v)) => *slot = v,
            (Some(Slot::Tap(slot)), ParamValue::Tap(v)) => *slot = v,
            (Some(Slot::Solo(slot)), ParamValue::Solo(v)) => *slot = v,
            _ => {}
        }
    }

    /// The place that holds `target`, if it exists.
    fn slot(&mut self, target: &ParamRef) -> Option<Slot<'_>> {
        Some(match *target {
            ParamRef::Channel(id, param) => {
                let ch = self.channels.iter_mut().find(|ch| ch.id == id)?;
                match param {
                    ChannelParam::Source => Slot::Source(&mut ch.source),
                    ChannelParam::Trim => Slot::Number(&mut ch.trim_db),
                    ChannelParam::InvertLeft => Slot::Switch(&mut ch.invert[0]),
                    ChannelParam::InvertRight => Slot::Switch(&mut ch.invert[1]),
                    ChannelParam::Align => Slot::Number(&mut ch.align_ms),
                    ChannelParam::Mute => Slot::Switch(&mut ch.mute),
                    ChannelParam::Fader => Slot::Number(&mut ch.fader_db),
                    ChannelParam::Pan => Slot::Number(&mut ch.pan),
                    ChannelParam::StereoMode => Slot::Mode(&mut ch.stereo_mode),
                    ChannelParam::StereoWidth => Slot::Number(&mut ch.stereo_width),
                    ChannelParam::Distance => Slot::Number(&mut ch.object.as_mut()?.distance),
                    // The position values.
                    _ => Slot::Number(position_slot(&mut ch.position, param)),
                }
            }
            ParamRef::Bus(id, param) => {
                let bus = self.buses.iter_mut().find(|bus| bus.id == id)?;
                match param {
                    BusParam::Mute => Slot::Switch(&mut bus.mute),
                    BusParam::Fader => Slot::Number(&mut bus.fader_db),
                    BusParam::Pan => Slot::Number(&mut bus.pan),
                    BusParam::FollowPan => Slot::Switch(&mut bus.follow_pan),
                    BusParam::Trim => Slot::Number(&mut bus.trim_db),
                    BusParam::InvertLeft => Slot::Switch(&mut bus.invert[0]),
                    BusParam::InvertRight => Slot::Switch(&mut bus.invert[1]),
                    BusParam::Delay => Slot::Number(&mut bus.delay_ms),
                }
            }
            ParamRef::Send { from, to, param } => {
                let send = self
                    .strip_mut(from)?
                    .sends_mut()
                    .iter_mut()
                    .find(|send| send.bus == to)?;
                match param {
                    SendParam::Level => Slot::Number(&mut send.level_db),
                    SendParam::Pan => Slot::Number(&mut send.pan),
                    SendParam::Tap => Slot::Tap(&mut send.tap),
                    SendParam::On => Slot::Switch(&mut send.on),
                    SendParam::Lfe => Slot::Number(&mut send.lfe_db),
                    SendParam::Azimuth
                    | SendParam::Elevation
                    | SendParam::Divergence
                    | SendParam::CentreShare
                    | SendParam::Spread => Slot::Number(position_slot(
                        &mut send.position,
                        send_position(param).unwrap_or(ChannelParam::Azimuth),
                    )),
                }
            }
            ParamRef::Fx(id, param) => {
                let fx = self.fx.iter_mut().find(|fx| fx.id == id)?;
                let desc = fx.kind.params().iter().find(|desc| desc.id == param)?;
                Slot::Number(fx.params.0.entry(param).or_insert(desc.default))
            }
            ParamRef::FxBypass(id) => {
                Slot::Switch(&mut self.fx.iter_mut().find(|fx| fx.id == id)?.bypass)
            }
            ParamRef::Plugin(id, param) => {
                let fx = self.fx.iter_mut().find(|fx| fx.id == id)?;
                Slot::Number(fx.plugin.as_mut()?.values.0.entry(param).or_insert(0.0))
            }
            ParamRef::Solo(StripRef::Channel(id)) => {
                Slot::Solo(&mut self.channels.iter_mut().find(|ch| ch.id == id)?.solo)
            }
            ParamRef::Solo(StripRef::Bus(id)) => {
                Slot::Solo(&mut self.buses.iter_mut().find(|bus| bus.id == id)?.solo)
            }
            ParamRef::CueLevel => Slot::Number(&mut self.cue.level_db),
            ParamRef::DcaFader(id) => {
                Slot::Number(&mut self.dcas.iter_mut().find(|dca| dca.id == id)?.fader_db)
            }
            ParamRef::DcaMute(id) => {
                Slot::Switch(&mut self.dcas.iter_mut().find(|dca| dca.id == id)?.mute)
            }
            ParamRef::MuteGroup(id) => {
                Slot::Switch(&mut self.mute_groups.iter_mut().find(|g| g.id == id)?.on)
            }
            ParamRef::Cue(param) => match param {
                CueParam::Dim => Slot::Switch(&mut self.cue.dim),
                CueParam::DimLevel => Slot::Number(&mut self.cue.dim_db),
                CueParam::Mono => Slot::Switch(&mut self.cue.mono),
                CueParam::PflTrim => Slot::Number(&mut self.cue.pfl_trim_db),
            },
            ParamRef::Generator(param) => match param {
                GeneratorParam::On => Slot::Switch(&mut self.generator.on),
                GeneratorParam::Kind => Slot::Kind(&mut self.generator.kind),
                GeneratorParam::Frequency => Slot::Number(&mut self.generator.freq_hz),
                GeneratorParam::Level => Slot::Number(&mut self.generator.level_db),
            },
            ParamRef::Talkback(param) => match param {
                TalkbackParam::On => Slot::Switch(&mut self.talkback.on),
                TalkbackParam::Level => Slot::Number(&mut self.talkback.level_db),
            },
        })
    }
}
