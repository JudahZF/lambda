//! Physical control: the MIDI map and the OSC settings.

use std::num::NonZeroU16;

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::id::{SceneId, StripRef};
use crate::param::ParamRef;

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
}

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

/// What a matched MIDI message does. CDDL `midi-action`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum MidiAction {
    /// Sets a continuous number: data 0 gives `min`, data 127 gives `max`,
    /// linear between. Both are finite and in the parameter's range; `min`
    /// may be above `max`.
    #[n(0)]
    SetParam {
        /// The parameter.
        #[n(0)]
        target: ParamRef,
        /// The value at data 0.
        #[cbor(n(1), with = "crate::cbor::float")]
        min: f32,
        /// The value at data 127.
        #[cbor(n(2), with = "crate::cbor::float")]
        max: f32,
    },
    /// Toggles the mute of a strip on each note on, or each control change
    /// with data 64 or more.
    #[n(1)]
    ToggleMute(#[n(0)] StripRef),
    /// Recalls a scene.
    #[n(2)]
    RecallScene(#[n(0)] SceneId),
}

impl MidiAction {
    /// The value that [`MidiAction::SetParam`] sets for `data`, or `None`
    /// for another action.
    pub fn scaled(&self, data: U7) -> Option<f32> {
        match *self {
            Self::SetParam { min, max, .. } => {
                let position = f32::from(data.get()) / f32::from(U7::MAX);
                Some(min + (max - min) * position)
            }
            Self::ToggleMute(_) | Self::RecallScene(_) => None,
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
