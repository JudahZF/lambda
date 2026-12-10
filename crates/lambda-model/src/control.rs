//! Physical control: the MIDI map and the OSC settings.

use std::num::NonZeroU16;

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::id::{SceneId, StripRef};
use crate::param::{BusParam, ChannelParam, ParamRef, ParamValue, ValueSpec};

/// Defines a small unsigned integer type with a maximum.
macro_rules! bounded_u8 {
    ($(#[$doc:meta])* $name:ident, $max:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u8);

        impl $name {
            /// The largest value.
            pub const MAX: u8 = $max;

            /// The value `n`, or `None` above the maximum.
            pub const fn new(n: u8) -> Option<Self> {
                if n <= $max { Some(Self(n)) } else { None }
            }

            /// The value.
            pub const fn get(self) -> u8 {
                self.0
            }
        }

        impl<C> Encode<C> for $name {
            fn encode<W: Write>(
                &self,
                e: &mut Encoder<W>,
                _: &mut C,
            ) -> Result<(), encode::Error<W::Error>> {
                e.u8(self.0)?.ok()
            }
        }

        impl<'b, C> Decode<'b, C> for $name {
            fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
                let position = d.position();
                Self::new(d.u8()?).ok_or_else(|| {
                    decode::Error::message(concat!(stringify!($name), " is out of range"))
                        .at(position)
                })
            }
        }
    };
}

pub(crate) use bounded_u8;

bounded_u8!(
    /// A MIDI channel, 0 to 15 (shown to operators as 1 to 16). CDDL
    /// `midi-channel`.
    MidiChannel,
    15
);
bounded_u8!(
    /// A 7-bit MIDI data value, 0 to 127. CDDL `u7`.
    U7,
    127
);

/// The kind and number of a MIDI message. CDDL `midi-message`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum MidiMessage {
    /// A control change with this controller number. Its value is the data.
    #[n(0)]
    ControlChange(#[n(0)] U7),
    /// A note on or off with this note number. The velocity is the data.
    #[n(1)]
    Note(#[n(0)] U7),
    /// A program change with this program number.
    #[n(2)]
    ProgramChange(#[n(0)] U7),
    /// A pitch bend: one 14-bit value per channel, as a motor fader sends
    /// it. Its value is the data, 0 to [`PITCH_BEND_MAX`].
    #[n(3)]
    PitchBend,
}

/// The largest pitch bend value: 14 bits.
pub const PITCH_BEND_MAX: u16 = 0x3fff;

/// The MIDI messages that a binding matches. CDDL `midi-pattern`:
/// `[channel, message]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct MidiPattern {
    /// The MIDI channel.
    #[n(0)]
    pub channel: MidiChannel,
    /// The message kind and number.
    #[n(1)]
    pub message: MidiMessage,
}

impl MidiMessage {
    /// The largest data value: 127, or [`PITCH_BEND_MAX`] for a pitch bend.
    pub const fn full_scale(self) -> u16 {
        match self {
            Self::PitchBend => PITCH_BEND_MAX,
            Self::ControlChange(_) | Self::Note(_) | Self::ProgramChange(_) => 127,
        }
    }

    /// True if `data` triggers a toggle, a fixed value or a recall: a note
    /// on (velocity above 0), a control change at 64 or above, any program
    /// change, or a pitch bend in the upper half.
    pub const fn triggers(self, data: u16) -> bool {
        match self {
            Self::ControlChange(_) | Self::PitchBend => data > self.full_scale() / 2,
            Self::Note(_) => data > 0,
            Self::ProgramChange(_) => true,
        }
    }

    /// The place of `data` on the scale: 0 at data 0, 1 at the full scale.
    pub fn position(self, data: u16) -> f32 {
        (f32::from(data) / f32::from(self.full_scale())).clamp(0.0, 1.0)
    }

    /// The data at `position` (0 to 1) on the scale, rounded.
    pub fn data_at(self, position: f32) -> u16 {
        let full = f32::from(self.full_scale());
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the product is 0 to the full scale after the clamp"
        )]
        let data = (position.clamp(0.0, 1.0) * full).round() as u16;
        data
    }
}

/// A step through the scenes. CDDL `scene-step`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum SceneStep {
    /// Recalls the next scene.
    #[n(0)]
    Go,
    /// Moves the next scene one scene up, with no recall.
    #[n(1)]
    Next,
    /// Moves the next scene one scene down, with no recall.
    #[n(2)]
    Previous,
    /// Takes back the last recall.
    #[n(3)]
    Undo,
}

impl SceneStep {
    /// Every step, in the order that operators see them.
    pub const ALL: [Self; 4] = [Self::Go, Self::Next, Self::Previous, Self::Undo];
}

/// What a matched MIDI message does. CDDL `midi-action`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum MidiAction {
    /// Sets a number: data 0 gives `min`, the full scale (127, or 16383
    /// for a pitch bend) gives `max`, linear between. Both are finite and in the parameter's range; `min` may be
    /// above `max`. A target that takes whole numbers (an FX toggle or
    /// choice) gets the nearest whole number.
    #[n(0)]
    SetParam {
        /// The parameter.
        #[n(0)]
        target: ParamRef,
        /// The value at data 0.
        #[cbor(n(1), with = "crate::cbor::float")]
        min: f32,
        /// The value at the full scale.
        #[cbor(n(2), with = "crate::cbor::float")]
        max: f32,
    },
    /// Toggles the mute of a strip on each trigger
    /// ([`MidiMessage::triggers`]).
    #[n(1)]
    ToggleMute(#[n(0)] StripRef),
    /// Recalls a scene on each trigger.
    #[n(2)]
    RecallScene(#[n(0)] SceneId),
    /// Toggles a switch parameter on each trigger: an FX bypass, a send
    /// on, a polarity invert or a mute.
    #[n(3)]
    Toggle(#[n(0)] ParamRef),
    /// Sets a parameter to `value` on each trigger. The parameter accepts
    /// the value.
    #[n(4)]
    SetTo {
        /// The parameter.
        #[n(0)]
        target: ParamRef,
        /// The value.
        #[n(1)]
        value: ParamValue,
    },
    /// Steps through the scenes on each trigger. It has no target and
    /// shows nothing on a controller.
    #[n(5)]
    Scene(#[n(0)] SceneStep),
    /// Clears every solo on each trigger (`Request::ClearSolo`). It has no
    /// target and shows nothing on a controller.
    #[n(6)]
    ClearSolo,
}

impl MidiAction {
    /// The parameter that the action changes, or `None` for a recall, a
    /// scene step and a clear solo.
    pub const fn target(&self) -> Option<ParamRef> {
        match *self {
            Self::SetParam { target, .. } | Self::Toggle(target) | Self::SetTo { target, .. } => {
                Some(target)
            }
            Self::ToggleMute(StripRef::Channel(id)) => {
                Some(ParamRef::Channel(id, ChannelParam::Mute))
            }
            Self::ToggleMute(StripRef::Bus(id)) => Some(ParamRef::Bus(id, BusParam::Mute)),
            Self::RecallScene(_) | Self::Scene(_) | Self::ClearSolo => None,
        }
    }

    /// The value that the action sets at `position` (the data on its
    /// scale, 0 to 1: [`MidiMessage::position`]) when the target holds
    /// `current` and accepts `spec`. `None` for a recall, a scene step and
    /// a clear solo, for a toggle or a fixed value without `trigger`, and
    /// for a value of the wrong kind. `SetParam` stays in the range, and on
    /// a target with whole numbers it rounds to the nearest one.
    pub fn value(
        &self,
        trigger: bool,
        position: f32,
        current: ParamValue,
        spec: &ValueSpec,
    ) -> Option<ParamValue> {
        match (*self, current, spec) {
            (Self::SetParam { min, max, .. }, _, ValueSpec::Number { range, whole }) => {
                let value = (min + (max - min) * position).clamp(*range.start(), *range.end());
                Some(ParamValue::Number(if *whole {
                    value
                        .round()
                        .clamp(range.start().ceil(), range.end().floor())
                } else {
                    value
                }))
            }
            (Self::ToggleMute(_) | Self::Toggle(_), ParamValue::Switch(on), _) if trigger => {
                Some(ParamValue::Switch(!on))
            }
            (Self::SetTo { value, .. }, _, _) if trigger => Some(value),
            _ => None,
        }
    }

    /// The place on the scale (0 to 1) that shows `current` on a
    /// controller: the inverse of [`MidiAction::value`] for `SetParam`, and
    /// for a toggle or a fixed value 1 when the target has the bound state
    /// (on, or `value`) and 0 when not. `None` for a recall, a scene step,
    /// a clear solo and a value of the wrong kind.
    pub fn data(&self, current: ParamValue) -> Option<f32> {
        let full = |on: bool| Some(if on { 1.0 } else { 0.0 });
        match (*self, current) {
            (Self::SetParam { min, max, .. }, ParamValue::Number(value)) => {
                let position = (value - min) / (max - min);
                // NaN (min == max, or a NaN value) shows as 0.
                Some(if position.is_nan() {
                    0.0
                } else {
                    position.clamp(0.0, 1.0)
                })
            }
            (Self::ToggleMute(_) | Self::Toggle(_), ParamValue::Switch(on)) => full(on),
            (Self::SetTo { value, .. }, current) => full(current == value),
            _ => None,
        }
    }
}

/// One MIDI binding. CDDL `midi-binding`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct MidiBinding {
    /// Key 0: the messages that trigger it.
    #[n(0)]
    pub pattern: MidiPattern,
    /// Key 1: what it does.
    #[n(1)]
    pub action: MidiAction,
}

/// The MIDI map: bindings in order. The first binding that matches a
/// message wins. CDDL `midi-map`.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(transparent)]
pub struct MidiMap(#[n(0)] pub Vec<MidiBinding>);

/// Fader positions of named levels, bottom to top: (dB, position). A
/// console fader: fine near 0 dB, coarse below -40 dB, off at the bottom.
/// The operator UI and a motor fader surface use the same taper.
const FADER_TAPER: [(f32, f32); 8] = [
    (-100.0, 0.0),
    (-60.0, 0.05),
    (-40.0, 0.15),
    (-30.0, 0.25),
    (-20.0, 0.4),
    (-10.0, 0.6),
    (0.0, 0.8),
    (10.0, 1.0),
];

/// Fader positions below this are off (`-inf` dB).
const FADER_OFF: f32 = 0.01;

/// The fader position (0 to 1) of a level in dB on the console taper.
/// `-inf` and NaN are at the bottom.
pub fn fader_position(db: f32) -> f32 {
    if db.is_nan() {
        return 0.0;
    }
    interpolate(db, |(db, position)| (db, position))
}

/// The level in dB at a fader position (0 to 1) on the console taper:
/// `-inf` below the off point, at most +10 dB.
pub fn fader_db(position: f32) -> f32 {
    if position.is_nan() || position < FADER_OFF {
        return f32::NEG_INFINITY;
    }
    interpolate(position, |(db, position)| (position, db))
}

/// Linear interpolation on [`FADER_TAPER`], with `pick` giving each point
/// as (x, y); held at the ends.
fn interpolate(x: f32, pick: impl Fn((f32, f32)) -> (f32, f32)) -> f32 {
    let mut previous = pick(FADER_TAPER[0]);
    if x <= previous.0 {
        return previous.1;
    }
    for point in &FADER_TAPER[1..] {
        let (x1, y1) = pick(*point);
        if x <= x1 {
            let (x0, y0) = previous;
            return y0 + (x - x0) / (x1 - x0) * (y1 - y0);
        }
        previous = (x1, y1);
    }
    previous.1
}

/// The default OSC UDP port.
pub const DEFAULT_OSC_PORT: NonZeroU16 = NonZeroU16::new(9000).unwrap();

/// The OSC server settings. CDDL `osc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct OscSettings {
    /// Key 0: true if the engine listens for OSC.
    #[n(0)]
    pub enabled: bool,
    /// Key 1: the UDP port.
    #[n(1)]
    pub port: NonZeroU16,
}

impl Default for OscSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_OSC_PORT,
        }
    }
}

#[cfg(test)]
mod tests {
    use lambda_catalogue::{FxKind, ParamKind, SampleRate, Width};

    use super::*;
    use crate::{
        Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, CueParam, Dca,
        DcaId, FxId, FxInstance, ModelError, MuteGroup, MuteGroupId, SendParam, Show, ShowId,
        SoftKey, SoftKeyAction, SoftKeyId, Solo, SourceSide, Tap,
    };

    /// A channel with a send to a bus and a reverb on its first insert.
    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "MIDI",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Stereo,
            BusProfile::In32,
        );
        let mut channel = Channel::new(ChannelId::generate(), "Vox", Width::Mono);
        channel.sends.push(BusSend::new(bus.id, Tap::PostFader));
        let fx = FxInstance::new(FxId::generate(), FxKind::Reverb, Width::Mono);
        channel.inserts[0] = Some(fx.id);
        show.channels.push(channel);
        show.buses.push(bus);
        show.fx.push(fx);
        show
    }

    fn bind(show: &mut Show, action: MidiAction) -> Result<(), ModelError> {
        show.midi.0 = vec![MidiBinding {
            pattern: MidiPattern {
                channel: MidiChannel::new(0).unwrap(),
                message: MidiMessage::ControlChange(U7::new(20).unwrap()),
            },
            action,
        }];
        show.validate()
    }

    #[test]
    fn toggle_and_set_to_fit_only_their_value_type() {
        let mut show = show();
        let channel = show.channels[0].id;
        let fx = show.fx[0].id;
        let send = ParamRef::Send {
            from: StripRef::Channel(channel),
            to: show.buses[0].id,
            param: SendParam::On,
        };
        let source = ParamRef::Channel(channel, ChannelParam::Source);
        let solo = ParamRef::Solo(StripRef::Channel(channel));
        let fader = ParamRef::Channel(channel, ChannelParam::Fader);
        let choice = show.fx[0]
            .kind
            .params()
            .iter()
            .find(|desc| matches!(desc.kind, ParamKind::Choice(_)))
            .unwrap();
        let choice = (ParamRef::Fx(fx, choice.id), choice.max);
        for target in [
            ParamRef::FxBypass(fx),
            send,
            ParamRef::Channel(channel, ChannelParam::InvertLeft),
        ] {
            assert_eq!(bind(&mut show, MidiAction::Toggle(target)), Ok(()));
        }
        for (target, value) in [
            (source, ParamValue::Source(SourceSide::B)),
            (solo, ParamValue::Solo(Solo::Pfl)),
            (send, ParamValue::Switch(false)),
            (choice.0, ParamValue::Number(choice.1)),
            (fader, ParamValue::Number(f32::NEG_INFINITY)),
        ] {
            assert_eq!(bind(&mut show, MidiAction::SetTo { target, value }), Ok(()));
        }
        // A whole-number target takes a SetParam; the binding rounds.
        let step = MidiAction::SetParam {
            target: choice.0,
            min: 0.0,
            max: choice.1,
        };
        assert_eq!(bind(&mut show, step), Ok(()));
        for target in [source, solo, fader, choice.0] {
            assert_eq!(
                bind(&mut show, MidiAction::Toggle(target)),
                Err(ModelError::MidiTarget(target))
            );
        }
        for (target, value) in [
            (source, ParamValue::Switch(true)),
            (solo, ParamValue::Source(SourceSide::A)),
            (choice.0, ParamValue::Number(0.5)),
            (choice.0, ParamValue::Number(choice.1 + 1.0)),
            (fader, ParamValue::Number(f32::NAN)),
        ] {
            assert_eq!(
                bind(&mut show, MidiAction::SetTo { target, value }),
                Err(ModelError::MidiTarget(target))
            );
        }
        let switch = MidiAction::SetParam {
            target: send,
            min: 0.0,
            max: 1.0,
        };
        assert_eq!(bind(&mut show, switch), Err(ModelError::MidiTarget(send)));
        // A scene step needs no object: it is valid in any show, and it
        // has no target, so no edit removes it.
        for step in SceneStep::ALL {
            assert_eq!(bind(&mut show, MidiAction::Scene(step)), Ok(()));
            assert_eq!(MidiAction::Scene(step).target(), None);
        }
    }

    #[test]
    fn every_action_round_trips_and_old_actions_keep_their_encoding() {
        let show = show();
        let channel = show.channels[0].id;
        let strip = StripRef::Channel(channel);
        let scene = SceneId::generate();
        let fader = ParamRef::Channel(channel, ChannelParam::Fader);
        for action in [
            MidiAction::SetParam {
                target: fader,
                min: -80.0,
                max: 10.0,
            },
            MidiAction::ToggleMute(strip),
            MidiAction::RecallScene(scene),
            MidiAction::Toggle(ParamRef::FxBypass(show.fx[0].id)),
            MidiAction::SetTo {
                target: ParamRef::Solo(strip),
                value: ParamValue::Solo(Solo::Afl),
            },
            MidiAction::Scene(SceneStep::Previous),
            MidiAction::ClearSolo,
        ] {
            let bytes = crate::cbor::encode(&action);
            assert_eq!(crate::cbor::decode::<MidiAction>(&bytes), Ok(action));
        }
        // [6]: ClearSolo, with no data.
        assert_eq!(crate::cbor::encode(&MidiAction::ClearSolo), [0x81, 0x06]);
        // Shows stored before indices 3 and 4 hold these arrays.
        let old = |index: u8, rest: &dyn Fn(&mut Encoder<Vec<u8>>)| {
            let mut e = Encoder::new(Vec::new());
            e.array(if index == 0 { 4 } else { 2 })
                .unwrap()
                .u8(index)
                .unwrap();
            rest(&mut e);
            crate::cbor::decode::<MidiAction>(&e.into_writer()).unwrap()
        };
        assert_eq!(
            old(0, &|e| {
                e.encode(fader)
                    .unwrap()
                    .f32(-80.0)
                    .unwrap()
                    .f32(10.0)
                    .unwrap();
            }),
            MidiAction::SetParam {
                target: fader,
                min: -80.0,
                max: 10.0
            }
        );
        assert_eq!(
            old(1, &|e| {
                e.encode(strip).unwrap();
            }),
            MidiAction::ToggleMute(strip)
        );
        assert_eq!(
            old(2, &|e| {
                e.encode(scene).unwrap();
            }),
            MidiAction::RecallScene(scene)
        );
    }

    /// A DCA fader and the cue values take a range; a DCA mute, a mute
    /// group and the cue switches take a toggle. `ClearSolo` needs no
    /// object. A soft key refuses a wrapped `ClearSolo`: it has its own.
    #[test]
    fn groups_and_the_cue_monitor_bind_and_clear_solo_needs_no_target() {
        let mut show = show();
        let dca = DcaId::generate();
        let group = MuteGroupId::generate();
        show.dcas.push(Dca::new(dca, "Drums"));
        show.mute_groups.push(MuteGroup::new(group, "Band"));
        for target in [
            ParamRef::DcaMute(dca),
            ParamRef::MuteGroup(group),
            ParamRef::Cue(CueParam::Dim),
            ParamRef::Cue(CueParam::Mono),
        ] {
            assert_eq!(bind(&mut show, MidiAction::Toggle(target)), Ok(()));
        }
        for (target, min, max) in [
            (ParamRef::DcaFader(dca), -80.0, 10.0),
            (ParamRef::Cue(CueParam::DimLevel), -40.0, 0.0),
            (ParamRef::Cue(CueParam::PflTrim), -24.0, 0.0),
        ] {
            let step = MidiAction::SetParam { target, min, max };
            assert_eq!(bind(&mut show, step), Ok(()));
            assert_eq!(
                bind(&mut show, MidiAction::Toggle(target)),
                Err(ModelError::MidiTarget(target))
            );
        }
        assert_eq!(bind(&mut show, MidiAction::ClearSolo), Ok(()));
        assert_eq!(MidiAction::ClearSolo.target(), None);

        show.midi.0.clear();
        let key = |action| SoftKey {
            id: SoftKeyId::generate(),
            label: String::new(),
            colour: None,
            action,
        };
        show.soft_keys = vec![key(SoftKeyAction::ClearSolo)];
        assert_eq!(show.validate(), Ok(()));
        let wrapped = key(SoftKeyAction::Control(MidiAction::ClearSolo));
        show.soft_keys = vec![wrapped.clone()];
        assert_eq!(show.validate(), Err(ModelError::SoftKeyAction(wrapped.id)));
    }

    #[test]
    #[allow(clippy::float_cmp, reason = "the ends of a scale are exact")]
    fn set_param_steps_through_every_choice_and_data_inverts_the_scale() {
        let show = show();
        let fx = &show.fx[0];
        let desc = fx
            .kind
            .params()
            .iter()
            .find(|desc| matches!(desc.kind, ParamKind::Choice(_)))
            .unwrap();
        let target = ParamRef::Fx(fx.id, desc.id);
        let (current, spec) = show.param(&target).unwrap();
        let step = MidiAction::SetParam {
            target,
            min: desc.min,
            max: desc.max,
        };
        let cc = MidiMessage::ControlChange(U7::new(7).unwrap());
        let mut seen = Vec::new();
        for data in 0..=u16::from(U7::MAX) {
            let value = step
                .value(false, cc.position(data), current, &spec)
                .unwrap();
            assert!(spec.accepts(value), "data {data} gave {value:?}");
            if seen.last() != Some(&value) {
                seen.push(value);
            }
        }
        let choices: Vec<_> = (0..=u8::MAX)
            .map(f32::from)
            .take_while(|n| *n <= desc.max)
            .map(ParamValue::Number)
            .collect();
        assert_eq!(seen, choices, "each choice once, in order");

        let fader = MidiAction::SetParam {
            target: ParamRef::Channel(show.channels[0].id, ChannelParam::Fader),
            min: -80.0,
            max: 10.0,
        };
        let (current, spec) = show.param(&fader.target().unwrap()).unwrap();
        // A 7-bit controller and a 14-bit pitch bend fader both round trip
        // every step of their scale, and reach both ends.
        for message in [cc, MidiMessage::PitchBend] {
            let full = message.full_scale();
            for data in 0..=full {
                let value = fader
                    .value(false, message.position(data), current, &spec)
                    .unwrap();
                let shown = fader.data(value).map(|at| message.data_at(at));
                assert_eq!(shown, Some(data), "round trip of {data} on {message:?}");
            }
            for (data, value) in [(0, -80.0), (full, 10.0)] {
                assert_eq!(
                    fader.value(false, message.position(data), current, &spec),
                    Some(ParamValue::Number(value))
                );
            }
        }
        assert_eq!(MidiMessage::PitchBend.full_scale(), 16383);
        // The centre, and values that the scale cannot show.
        assert_eq!(
            fader
                .data(ParamValue::Number(-35.0))
                .map(|at| cc.data_at(at)),
            Some(64)
        );
        assert_eq!(fader.data(ParamValue::Number(f32::NEG_INFINITY)), Some(0.0));
        let reversed = MidiAction::SetParam {
            target: fader.target().unwrap(),
            min: 10.0,
            max: -80.0,
        };
        assert_eq!(
            reversed.data(ParamValue::Number(f32::NEG_INFINITY)),
            Some(1.0)
        );
        // A pitch bend triggers in its upper half, as a controller at 64.
        assert!(!MidiMessage::PitchBend.triggers(8191));
        assert!(MidiMessage::PitchBend.triggers(8192));
    }
}
