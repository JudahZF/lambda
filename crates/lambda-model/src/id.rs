//! Stable object IDs and typed references to objects.
//!
//! Every object has a stable 128-bit ID, a `UUIDv7`. A client makes the IDs
//! of the objects that it creates, so later edits in the same transaction
//! can refer to them. Validation checks that every ID in a show is unique,
//! across all object types.

use std::fmt;

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};
use uuid::Uuid;

/// Defines a typed object ID. CBOR: `bstr .size 16`.
macro_rules! object_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub Uuid);

        impl $name {
            /// Makes a new ID: a `UUIDv7` from the clock and random bits.
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.0)
            }
        }

        impl<C> Encode<C> for $name {
            fn encode<W: Write>(
                &self,
                e: &mut Encoder<W>,
                _: &mut C,
            ) -> Result<(), encode::Error<W::Error>> {
                e.bytes(self.0.as_bytes())?.ok()
            }
        }

        impl<'b, C> Decode<'b, C> for $name {
            fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
                let position = d.position();
                Uuid::from_slice(d.bytes()?).map(Self).map_err(|_| {
                    decode::Error::message(concat!(stringify!($name), " is not 16 bytes"))
                        .at(position)
                })
            }
        }
    };
}

object_id!(
    /// The ID of a show. CDDL `show-id`.
    ShowId
);
object_id!(
    /// The ID of a channel. CDDL `channel-id`.
    ChannelId
);
object_id!(
    /// The ID of a bus. CDDL `bus-id`.
    BusId
);
object_id!(
    /// The ID of an FX instance. CDDL `fx-id`.
    FxId
);
object_id!(
    /// The ID of a scene. CDDL `scene-id`.
    SceneId
);
object_id!(
    /// The ID of a channel template. CDDL `template-id`.
    TemplateId
);
object_id!(
    /// The ID of an AES67 receive or send. CDDL `stream-id`.
    StreamId
);
object_id!(
    /// The ID of a layer. CDDL `layer-id`.
    LayerId
);
object_id!(
    /// The ID of a DCA group. CDDL `dca-id`.
    DcaId
);
object_id!(
    /// The ID of a mute group. CDDL `mute-group-id`.
    MuteGroupId
);
object_id!(
    /// The ID of a soft key. CDDL `soft-key-id`.
    SoftKeyId
);
object_id!(
    /// The ID of a preamp. CDDL `preamp-id`.
    PreampId
);
object_id!(
    /// The ID of an output alignment group. CDDL `alignment-group-id`.
    AlignmentGroupId
);
object_id!(
    /// The ID of an object renderer. CDDL `renderer-id`.
    RendererId
);
object_id!(
    /// The ID of an automix group. CDDL `automix-group-id`.
    AutomixGroupId
);
object_id!(
    /// The ID of a gang. CDDL `gang-id`.
    GangId
);
object_id!(
    /// The ID of a cue list. CDDL `cue-list-id`.
    CueListId
);
object_id!(
    /// The ID of a cue in a cue list. CDDL `list-cue-id`.
    ListCueId
);

/// A channel or a bus. CDDL `strip-ref`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(flat)]
pub enum StripRef {
    /// A channel.
    #[n(0)]
    Channel(#[n(0)] ChannelId),
    /// A bus.
    #[n(1)]
    Bus(#[n(0)] BusId),
}

/// Any object with an ID. Errors and admission reasons use it to name the
/// objects at fault. CDDL `object-ref`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(flat)]
pub enum ObjectRef {
    /// A channel.
    #[n(0)]
    Channel(#[n(0)] ChannelId),
    /// A bus.
    #[n(1)]
    Bus(#[n(0)] BusId),
    /// An FX instance.
    #[n(2)]
    Fx(#[n(0)] FxId),
    /// A scene.
    #[n(3)]
    Scene(#[n(0)] SceneId),
    /// A channel template.
    #[n(4)]
    Template(#[n(0)] TemplateId),
    /// An AES67 receive or send.
    #[n(5)]
    Stream(#[n(0)] StreamId),
    /// A layer.
    #[n(6)]
    Layer(#[n(0)] LayerId),
    /// A DCA group.
    #[n(7)]
    Dca(#[n(0)] DcaId),
    /// A mute group.
    #[n(8)]
    MuteGroup(#[n(0)] MuteGroupId),
    /// A soft key.
    #[n(9)]
    SoftKey(#[n(0)] SoftKeyId),
    /// An automix group.
    #[n(10)]
    AutomixGroup(#[n(0)] AutomixGroupId),
    /// A gang.
    #[n(11)]
    Gang(#[n(0)] GangId),
    /// A cue list.
    #[n(12)]
    CueList(#[n(0)] CueListId),
    /// A preamp.
    #[n(30)]
    Preamp(#[n(0)] PreampId),
    /// An output alignment group.
    #[n(20)]
    AlignmentGroup(#[n(0)] AlignmentGroupId),
    /// An object renderer.
    #[n(51)]
    Renderer(#[n(0)] RendererId),
}

impl ObjectRef {
    /// The UUID of the object.
    pub const fn uuid(self) -> Uuid {
        match self {
            Self::Channel(ChannelId(id))
            | Self::Bus(BusId(id))
            | Self::Fx(FxId(id))
            | Self::Scene(SceneId(id))
            | Self::Template(TemplateId(id))
            | Self::Stream(StreamId(id))
            | Self::Layer(LayerId(id))
            | Self::Dca(DcaId(id))
            | Self::MuteGroup(MuteGroupId(id))
            | Self::SoftKey(SoftKeyId(id))
            | Self::AutomixGroup(AutomixGroupId(id))
            | Self::Gang(GangId(id))
            | Self::CueList(CueListId(id))
            | Self::Preamp(PreampId(id))
            | Self::AlignmentGroup(AlignmentGroupId(id))
            | Self::Renderer(RendererId(id)) => id,
        }
    }
}

/// A DCA group or a mute group. CDDL `group-ref`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(flat)]
pub enum GroupRef {
    /// A DCA group.
    #[n(0)]
    Dca(#[n(0)] DcaId),
    /// A mute group.
    #[n(1)]
    Mute(#[n(0)] MuteGroupId),
}

impl From<GroupRef> for ObjectRef {
    fn from(group: GroupRef) -> Self {
        match group {
            GroupRef::Dca(id) => Self::Dca(id),
            GroupRef::Mute(id) => Self::MuteGroup(id),
        }
    }
}

impl From<StripRef> for ObjectRef {
    fn from(strip: StripRef) -> Self {
        match strip {
            StripRef::Channel(id) => Self::Channel(id),
            StripRef::Bus(id) => Self::Bus(id),
        }
    }
}
