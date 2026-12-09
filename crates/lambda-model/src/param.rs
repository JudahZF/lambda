//! Parameters: typed references to one value, values, ranges and parameter
//! sets.
//!
//! A parameter set changes one value and needs no admission. The engine
//! applies it at the next block, with an optional ramp.

use std::ops::RangeInclusive;

use lambda_catalogue::base::StereoMode;
use lambda_catalogue::generator::GeneratorKind;
use lambda_catalogue::{BusFormat, ParamDesc, ParamId, ParamKind, Width};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::automix::{AutomixGroupParam, AutomixMemberParam};
use crate::cue::{CueBus, CueId};
use crate::error::ModelError;
use crate::fx::PluginParamId;
use crate::id::{AutomixGroupId, BusId, ChannelId, DcaId, FxId, MuteGroupId, StripRef};
use crate::show::{Objects, Show};
use crate::signals::{GeneratorParam, TalkbackParam};
use crate::strip::{BusSend, Position, Solo, SourceSide, Tap};

/// The value ranges of the base strip, sends and the cue bus. The model
/// owns these ranges; FX ranges come from `lambda-catalogue`.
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
    /// Cue bus output delay, ms: the bus delay's range.
    pub const CUE_DELAY_MS: RangeInclusive<f32> = BUS_DELAY_MS;
    /// Signal generator frequency, Hz.
    pub const GENERATOR_HZ: RangeInclusive<f32> =
        lambda_catalogue::generator::MIN_FREQ_HZ..=lambda_catalogue::generator::MAX_FREQ_HZ;
    /// Signal generator level, dBFS: the sine peak, the noise RMS. At the
    /// top no kind reaches full scale.
    pub const GENERATOR_DB: RangeInclusive<f32> =
        lambda_catalogue::generator::MIN_LEVEL_DB..=lambda_catalogue::generator::MAX_LEVEL_DB;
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
    /// The output delay.
    #[n(4)]
    Delay,
    /// The level of the external input.
    #[n(5)]
    ExternalLevel,
    /// The external input on or off.
    #[n(6)]
    ExternalOn,
    /// Solo in place armed or not.
    #[n(7)]
    SoloInPlace,
    /// An input solo overrides a bus solo, or not.
    #[n(8)]
    InputPriority,
}

impl CueParam {
    /// The value in words, in lower case: `dim level`, `PFL trim`.
    pub const fn words(self) -> &'static str {
        match self {
            Self::Dim => "dim",
            Self::DimLevel => "dim level",
            Self::Mono => "mono",
            Self::PflTrim => "PFL trim",
            Self::Delay => "output delay",
            Self::ExternalLevel => "external input level",
            Self::ExternalOn => "external input switch",
            Self::SoloInPlace => "solo in place",
            Self::InputPriority => "input priority",
        }
    }

    /// Every monitor value of a cue bus.
    pub const ALL: [Self; 9] = [
        Self::Dim,
        Self::DimLevel,
        Self::Mono,
        Self::PflTrim,
        Self::Delay,
        Self::ExternalLevel,
        Self::ExternalOn,
        Self::SoloInPlace,
        Self::InputPriority,
    ];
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
    /// The solo state of a strip on Cue A.
    #[n(5)]
    Solo(#[n(0)] StripRef),
    /// The level of Cue A.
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
    /// A monitor parameter of Cue A.
    #[n(11)]
    Cue(#[n(0)] CueParam),
    /// A parameter of the signal generator. Scenes do not store it.
    #[n(12)]
    Generator(#[n(0)] GeneratorParam),
    /// A parameter of talkback. Scenes do not store it.
    #[n(13)]
    Talkback(#[n(0)] TalkbackParam),
    /// A value of an automix group: on, the NOM threshold or step.
    #[n(14)]
    AutomixGroup(#[n(0)] AutomixGroupId, #[n(1)] AutomixGroupParam),
    /// A parameter of the automix member that is this channel.
    #[n(15)]
    AutomixMember(#[n(0)] ChannelId, #[n(1)] AutomixMemberParam),
    /// The solo state of a strip on Cue B.
    #[n(16)]
    SoloB(#[n(0)] StripRef),
    /// The level of Cue B.
    #[n(17)]
    CueLevelB,
    /// A monitor parameter of Cue B.
    #[n(18)]
    CueB(#[n(0)] CueParam),
    /// A value of a channel's preamp model stage, by the parameter ID of
    /// [`PREAMP_PARAMS`](crate::PREAMP_PARAMS).
    #[n(19)]
    Preamp(
        #[n(0)] ChannelId,
        #[cbor(n(1), with = "crate::cbor::param_id")] ParamId,
    ),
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
    /// FX parameters and FX bypass, and a channel's automix weight and
    /// bypass.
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
    /// DCA fader and mute, the mute group switches and the automix group
    /// switches. They belong to no strip: only a scope rule for every
    /// strip holds them.
    #[n(5)]
    Groups,
    /// The gain and pad of every preamp (`Scene::preamps`). They belong to
    /// no strip: only a scope rule for every strip holds them. Phantom
    /// power and the high-pass filter are in no group.
    #[n(6)]
    Preamps,
    /// The strip's name and colour (`Scene::names`). A recall changes them
    /// by edits. Off in every scene from before this group, and in a new
    /// scene ([`crate::RecallScope::everything`]).
    #[n(7)]
    Names,
    /// The strip's DCA and mute group membership (`Scene::members`). A
    /// recall changes it by edits. Off in every scene from before this
    /// group, and in a new scene.
    #[n(8)]
    Membership,
}

impl ParamGroup {
    /// Every group.
    pub const ALL: [Self; 9] = [
        Self::Input,
        Self::Inserts,
        Self::FaderMute,
        Self::Sends,
        Self::Pan,
        Self::Groups,
        Self::Preamps,
        Self::Names,
        Self::Membership,
    ];

    /// True for a group of each strip: a rule that lists strips can hold
    /// it. The groups and the preamps belong to no strip.
    pub const fn of_strip(self) -> bool {
        !matches!(self, Self::Groups | Self::Preamps)
    }
}

impl ParamRef {
    /// The solo state of `strip` on `cue`.
    pub const fn solo(cue: CueId, strip: StripRef) -> Self {
        match cue {
            CueId::A => Self::Solo(strip),
            CueId::B => Self::SoloB(strip),
        }
    }

    /// The level of `cue`.
    pub const fn cue_level(cue: CueId) -> Self {
        match cue {
            CueId::A => Self::CueLevel,
            CueId::B => Self::CueLevelB,
        }
    }

    /// The monitor parameter `param` of `cue`.
    pub const fn cue_param(cue: CueId, param: CueParam) -> Self {
        match cue {
            CueId::A => Self::Cue(param),
            CueId::B => Self::CueB(param),
        }
    }

    /// The cue bus and strip of a solo state, or `None` for every other
    /// parameter.
    pub const fn solo_strip(&self) -> Option<(CueId, StripRef)> {
        match *self {
            Self::Solo(strip) => Some((CueId::A, strip)),
            Self::SoloB(strip) => Some((CueId::B, strip)),
            _ => None,
        }
    }

    /// The cue bus of a cue parameter: a solo, a level or a monitor value.
    /// `None` for every other parameter.
    pub const fn cue(&self) -> Option<CueId> {
        match self {
            Self::Solo(_) | Self::CueLevel | Self::Cue(_) => Some(CueId::A),
            Self::SoloB(_) | Self::CueLevelB | Self::CueB(_) => Some(CueId::B),
            _ => None,
        }
    }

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
            | Self::Preamp(..)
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
            Self::Fx(..) | Self::FxBypass(_) | Self::Plugin(..) | Self::AutomixMember(..) => {
                ParamGroup::Inserts
            }
            Self::DcaFader(_) | Self::DcaMute(_) | Self::MuteGroup(_) | Self::AutomixGroup(..) => {
                ParamGroup::Groups
            }
            Self::Solo(_)
            | Self::CueLevel
            | Self::Cue(_)
            | Self::SoloB(_)
            | Self::CueLevelB
            | Self::CueB(_)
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
        CueParam::Delay => (Number(cue.delay_ms), ValueSpec::number(range::CUE_DELAY_MS)),
        CueParam::ExternalLevel => (Number(cue.external_db), ValueSpec::number(range::CUE_DB)),
        CueParam::ExternalOn => (Switch(cue.external_on), ValueSpec::Switch),
        CueParam::SoloInPlace => (Switch(cue.solo_in_place), ValueSpec::Switch),
        CueParam::InputPriority => (Switch(cue.input_priority), ValueSpec::Switch),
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

/// Every parameter of a send into a bus of `format`, in order: level, pan,
/// tap and on; the own position into a surround bus; the LFE level into a
/// format with LFE. The one list for capture, checks and a pasted send.
pub fn send_params(format: BusFormat) -> Vec<SendParam> {
    let mut params = vec![
        SendParam::Level,
        SendParam::Pan,
        SendParam::Tap,
        SendParam::On,
    ];
    if format.is_surround() {
        params.extend([
            SendParam::Azimuth,
            SendParam::Elevation,
            SendParam::Divergence,
            SendParam::CentreShare,
            SendParam::Spread,
        ]);
    }
    if format.lfe().is_some() {
        params.push(SendParam::Lfe);
    }
    params
}

/// The value of `param` of `send` and the values that it accepts.
pub fn send_param(send: &BusSend, param: SendParam) -> (ParamValue, ValueSpec) {
    use ParamValue::{Number, Switch};
    match param {
        SendParam::Level => (Number(send.level_db), ValueSpec::number(range::SEND_DB)),
        SendParam::Pan => (Number(send.pan), ValueSpec::number(range::PAN)),
        SendParam::Tap => (ParamValue::Tap(send.tap), ValueSpec::Tap),
        SendParam::On => (Switch(send.on), ValueSpec::Switch),
        SendParam::Lfe => (Number(send.lfe_db), ValueSpec::number(range::SEND_DB)),
        SendParam::Azimuth
        | SendParam::Elevation
        | SendParam::Divergence
        | SendParam::CentreShare
        | SendParam::Spread => position_param(
            &send.position,
            send_position(param).unwrap_or(ChannelParam::Azimuth),
        ),
    }
}

/// The values of the FX instance `instance` (ID `fx`) after its bypass, as
/// [`Show::param`] gives them: its catalogue parameters, then the plug-in
/// values that the show holds.
fn instance_values(
    fx: FxId,
    instance: &crate::fx::FxInstance,
) -> impl Iterator<Item = StripValue> + '_ {
    let catalogue = instance.kind.params().iter().map(move |desc| {
        let value = (
            ParamValue::Number(instance.params.value(desc)),
            ValueSpec::fx(desc),
        );
        (ParamRef::Fx(fx, desc.id), Ok(value))
    });
    let plugin = (instance.plugin.iter()).flat_map(move |plugin| {
        plugin.values.0.iter().map(move |(id, value)| {
            let value = (
                ParamValue::Number(*value),
                ValueSpec::number(range::NORMALIZED),
            );
            (ParamRef::Plugin(fx, *id), Ok(value))
        })
    });
    catalogue.chain(plugin)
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

/// One parameter of a strip and what [`Show::param`] gives for it.
pub(crate) type StripValue = (ParamRef, Result<(ParamValue, ValueSpec), ModelError>);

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
    /// A plug-in parameter that the show does not hold has the value 0.0
    /// here, a placeholder: its real value is in the plug-in's state.
    /// Code that acts on a current value (a ramp start, an undo record, a
    /// recall plan) uses [`Show::known_value`].
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] when the object does not exist, and
    /// [`ModelError::NoSuchParam`] when the object has no such parameter.
    pub fn param(&self, target: &ParamRef) -> Result<(ParamValue, ValueSpec), ModelError> {
        self.param_in(self, target)
    }

    /// [`Show::param`], with the objects from `objects`.
    pub(crate) fn param_in(
        &self,
        objects: &impl Objects,
        target: &ParamRef,
    ) -> Result<(ParamValue, ValueSpec), ModelError> {
        use ParamValue::{Number, Switch};
        let no_param = || ModelError::NoSuchParam(*target);
        Ok(match *target {
            ParamRef::Channel(id, param) => self
                .channel_param(objects.channel(id)?, param)
                .ok_or_else(no_param)?,
            ParamRef::Bus(id, param) => {
                let bus = objects.bus(id)?;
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
                let send = objects
                    .strip(from)?
                    .sends()
                    .iter()
                    .find(|send| send.bus == to)
                    .ok_or(ModelError::NoSuchSend { from, to })?;
                if !send_params(objects.bus(to)?.format).contains(&param) {
                    return Err(no_param());
                }
                send_param(send, param)
            }
            ParamRef::Fx(id, param) => {
                let fx = objects.fx(id)?;
                let desc = fx
                    .kind
                    .params()
                    .iter()
                    .find(|desc| desc.id == param)
                    .ok_or_else(no_param)?;
                (Number(fx.params.value(desc)), ValueSpec::fx(desc))
            }
            ParamRef::FxBypass(id) => (Switch(objects.fx(id)?.bypass), ValueSpec::Switch),
            ParamRef::Preamp(id, param) => {
                let channel = objects.channel(id)?;
                let desc = (crate::PREAMP_PARAMS.iter())
                    .find(|desc| desc.id == param)
                    .ok_or_else(no_param)?;
                (Number(channel.preamp.value(desc)), ValueSpec::fx(desc))
            }
            ParamRef::Plugin(id, param) => {
                let plugin = objects.fx(id)?.plugin.as_ref().ok_or_else(no_param)?;
                let value = plugin.values.0.get(&param).copied().unwrap_or(0.0);
                (Number(value), ValueSpec::number(range::NORMALIZED))
            }
            ParamRef::Solo(strip) | ParamRef::SoloB(strip) => {
                objects.strip(strip)?;
                let cue = target.cue().unwrap_or_default();
                (ParamValue::Solo(self.solo(cue, strip)), ValueSpec::Solo)
            }
            ParamRef::CueLevel | ParamRef::CueLevelB => {
                let cue = self.cue_bus(target.cue().unwrap_or_default());
                (Number(cue.level_db), ValueSpec::number(range::CUE_DB))
            }
            ParamRef::DcaFader(_) | ParamRef::DcaMute(_) | ParamRef::MuteGroup(_) => {
                self.group_param(target)?
            }
            ParamRef::Cue(param) => cue_param(&self.cue, param),
            ParamRef::CueB(param) => cue_param(&self.cue_b, param),
            ParamRef::Generator(_) | ParamRef::Talkback(_) => self.signal_param(target)?,
            ParamRef::AutomixGroup(..) | ParamRef::AutomixMember(..) => {
                self.automix_param(target)?
            }
        })
    }

    /// The current value of `target`, or `None` when the object does not
    /// exist or the show does not know the value: a plug-in parameter that
    /// the instance's values do not hold.
    pub fn known_value(&self, target: &ParamRef) -> Option<ParamValue> {
        self.known_value_in(self, target)
    }

    /// [`Show::known_value`], with the objects from `objects`.
    pub(crate) fn known_value_in(
        &self,
        objects: &impl Objects,
        target: &ParamRef,
    ) -> Option<ParamValue> {
        if let ParamRef::Plugin(fx, param) = *target {
            let values = &objects.fx(fx).ok()?.plugin.as_ref()?.values;
            return values.0.get(&param).map(|value| ParamValue::Number(*value));
        }
        self.param_in(objects, target).ok().map(|(value, _)| value)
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
    /// The error that [`Show::check_sets`] gives.
    pub fn apply_sets(&mut self, sets: &[ParamSet]) -> Result<(), ModelError> {
        self.check_sets(sets)?;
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
        self.check_value(set)?;
        self.check_sip_sets(std::slice::from_ref(set))
    }

    /// Checks a batch of parameter sets that applies as one: each set as
    /// [`Show::check_set`] checks it, then each rule that holds across
    /// several parameters once, on the state after the whole batch (solo
    /// in place on one cue bus at most). Checking each set against the show
    /// before the batch let two sets that each pass break the rule
    /// together.
    ///
    /// # Errors
    ///
    /// The error of the first set that fails, then the batch's rule.
    pub fn check_sets(&self, sets: &[ParamSet]) -> Result<(), ModelError> {
        sets.iter().try_for_each(|set| self.check_value(set))?;
        self.check_sip_sets(sets)
    }

    /// The target, the kind and range of the value, and the ramp of one set.
    fn check_value(&self, set: &ParamSet) -> Result<(), ModelError> {
        let (_, spec) = self.param(&set.target)?;
        spec.check(set.target, set.value)?;
        if set.ramp.is_some() && !spec.can_ramp() {
            return Err(ModelError::RampNotAllowed(set.target));
        }
        Ok(())
    }

    /// Every parameter of `strip` in a fixed order: base parameters (with
    /// the automix weight and bypass of a member channel), sends,
    /// then the FX in insert order (bypass, then catalogue parameters, or
    /// the plug-in values that the show holds), then solo on Cue A and on
    /// Cue B. Empty if the
    /// strip does not exist.
    pub fn strip_params(&self, strip: StripRef) -> Vec<ParamRef> {
        let values = self.strip_values(self, strip);
        values.into_iter().map(|(target, _)| target).collect()
    }

    /// [`Show::strip_params`], each with what [`Show::param`] gives for it,
    /// with the objects from `objects`. The walk holds each object, so it
    /// finds no parameter by its ID: the IDs of an FX kind and of the
    /// preamp are unique.
    pub(crate) fn strip_values(&self, objects: &impl Objects, strip: StripRef) -> Vec<StripValue> {
        use ParamValue::Number;
        let mut params = Vec::new();
        let Ok(view) = objects.strip(strip) else {
            return params;
        };
        let found = |target: ParamRef| (target, self.param_in(objects, &target));
        match strip {
            StripRef::Channel(id) => {
                let Ok(ch) = objects.channel(id) else {
                    return params;
                };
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
                if self.has_position(ch) {
                    base.extend(POSITION_PARAMS);
                }
                if ch.object.is_some() {
                    base.push(ChannelParam::Distance);
                }
                params.extend(base.into_iter().map(|param| {
                    let target = ParamRef::Channel(id, param);
                    let value = self.channel_param(ch, param);
                    (target, value.ok_or(ModelError::NoSuchParam(target)))
                }));
                params.extend((crate::PREAMP_PARAMS.iter()).map(|desc| {
                    let value = (Number(ch.preamp.value(desc)), ValueSpec::fx(desc));
                    (ParamRef::Preamp(id, desc.id), Ok(value))
                }));
                if self.automix_of(id).is_some() {
                    params.extend(
                        [
                            AutomixMemberParam::Weight,
                            AutomixMemberParam::Bypass,
                            AutomixMemberParam::Chair,
                        ]
                        .map(|param| found(ParamRef::AutomixMember(id, param))),
                    );
                }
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
                params.extend(base.into_iter().map(|p| found(ParamRef::Bus(id, p))));
            }
        }
        for send in view.sends() {
            let bus = objects.bus(send.bus);
            let format = bus.as_ref().map_or(BusFormat::Mono, |bus| bus.format);
            // A second send to a bus has the values of the first, as in
            // `Show::param`.
            let first = (view.sends().iter())
                .find(|other| other.bus == send.bus)
                .unwrap_or(send);
            params.extend(send_params(format).into_iter().map(|param| {
                let target = ParamRef::Send {
                    from: strip,
                    to: send.bus,
                    param,
                };
                let value = bus.as_ref().map(|_| send_param(first, param));
                (target, value.map_err(Clone::clone))
            }));
        }
        for fx in view.inserts().iter().flatten() {
            params.push(found(ParamRef::FxBypass(*fx)));
            if let Ok(instance) = objects.fx(*fx) {
                params.extend(instance_values(*fx, instance));
            }
        }
        params.extend([found(ParamRef::Solo(strip)), found(ParamRef::SoloB(strip))]);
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
    /// and mute, then each mute group's switch, then each automix group's
    /// switch, in show order.
    pub fn group_params(&self) -> Vec<ParamRef> {
        let dcas = (self.dcas.iter())
            .flat_map(|dca| [ParamRef::DcaFader(dca.id), ParamRef::DcaMute(dca.id)]);
        let groups = (self.mute_groups.iter()).map(|group| ParamRef::MuteGroup(group.id));
        dcas.chain(groups).chain(self.automix_params()).collect()
    }

    /// The strip that holds the parameter `target`, or `None` for the cue
    /// bus, a group, the generator, talkback and an FX instance that no
    /// strip holds.
    pub fn owner(&self, target: &ParamRef) -> Option<StripRef> {
        match *target {
            ParamRef::Channel(id, _) | ParamRef::AutomixMember(id, _) | ParamRef::Preamp(id, _) => {
                Some(StripRef::Channel(id))
            }
            ParamRef::Bus(id, _) => Some(StripRef::Bus(id)),
            ParamRef::Send { from, .. } | ParamRef::Solo(from) | ParamRef::SoloB(from) => {
                Some(from)
            }
            ParamRef::Fx(fx, _) | ParamRef::FxBypass(fx) | ParamRef::Plugin(fx, _) => {
                self.fx_owner(fx)
            }
            ParamRef::CueLevel
            | ParamRef::Cue(_)
            | ParamRef::CueLevelB
            | ParamRef::CueB(_)
            | ParamRef::Generator(_)
            | ParamRef::Talkback(_)
            | ParamRef::DcaFader(_)
            | ParamRef::DcaMute(_)
            | ParamRef::MuteGroup(_)
            | ParamRef::AutomixGroup(..) => None,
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
        // A preamp value at its default leaves the map, so a channel at the
        // defaults has none (`Channel` key 38 absent) and compares equal.
        if let ParamRef::Preamp(id, param) = *target
            && let Some(channel) = self.channels.iter_mut().find(|ch| ch.id == id)
            && let Some(desc) = crate::PREAMP_PARAMS.iter().find(|desc| desc.id == param)
            && channel.preamp.0.get(&param) == Some(&desc.default)
        {
            channel.preamp.0.remove(&param);
        }
    }

    /// The place that holds `target`, if it exists.
    #[allow(clippy::too_many_lines, reason = "one short arm per parameter kind")]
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
            ParamRef::SoloB(StripRef::Channel(id)) => {
                Slot::Solo(&mut self.channels.iter_mut().find(|ch| ch.id == id)?.solo_b)
            }
            ParamRef::SoloB(StripRef::Bus(id)) => {
                Slot::Solo(&mut self.buses.iter_mut().find(|bus| bus.id == id)?.solo_b)
            }
            ParamRef::CueLevel => Slot::Number(&mut self.cue.level_db),
            ParamRef::CueLevelB => Slot::Number(&mut self.cue_b.level_db),
            ParamRef::DcaFader(id) => {
                Slot::Number(&mut self.dcas.iter_mut().find(|dca| dca.id == id)?.fader_db)
            }
            ParamRef::DcaMute(id) => {
                Slot::Switch(&mut self.dcas.iter_mut().find(|dca| dca.id == id)?.mute)
            }
            ParamRef::MuteGroup(id) => {
                Slot::Switch(&mut self.mute_groups.iter_mut().find(|g| g.id == id)?.on)
            }
            ParamRef::Cue(param) | ParamRef::CueB(param) => {
                let cue = self.cue_bus_mut(target.cue().unwrap_or_default());
                match param {
                    CueParam::Dim => Slot::Switch(&mut cue.dim),
                    CueParam::DimLevel => Slot::Number(&mut cue.dim_db),
                    CueParam::Mono => Slot::Switch(&mut cue.mono),
                    CueParam::PflTrim => Slot::Number(&mut cue.pfl_trim_db),
                    CueParam::Delay => Slot::Number(&mut cue.delay_ms),
                    CueParam::ExternalLevel => Slot::Number(&mut cue.external_db),
                    CueParam::ExternalOn => Slot::Switch(&mut cue.external_on),
                    CueParam::SoloInPlace => Slot::Switch(&mut cue.solo_in_place),
                    CueParam::InputPriority => Slot::Switch(&mut cue.input_priority),
                }
            }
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
            ParamRef::AutomixGroup(id, param) => {
                let group = self.automix.iter_mut().find(|g| g.id == id)?;
                match param {
                    AutomixGroupParam::On => Slot::Switch(&mut group.on),
                    AutomixGroupParam::Threshold => Slot::Number(&mut group.threshold_db),
                    AutomixGroupParam::NomStep => Slot::Number(&mut group.nom_step_db),
                }
            }
            ParamRef::Preamp(id, param) => {
                let channel = self.channels.iter_mut().find(|ch| ch.id == id)?;
                let desc = (crate::PREAMP_PARAMS.iter()).find(|desc| desc.id == param)?;
                Slot::Number(channel.preamp.0.entry(param).or_insert(desc.default))
            }
            ParamRef::AutomixMember(channel, param) => {
                let member = self.automix_member_mut(channel)?;
                match param {
                    AutomixMemberParam::Weight => Slot::Number(&mut member.weight_db),
                    AutomixMemberParam::Bypass => Slot::Switch(&mut member.bypass),
                    AutomixMemberParam::Chair => Slot::Switch(&mut member.chair),
                }
            }
        })
    }
}
