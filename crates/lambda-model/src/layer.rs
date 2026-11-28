//! Layers: the operator's own pages of strips, as on a console.
//!
//! A layer is a row of columns from the left; each column holds a strip, a
//! DCA group, a mute group, or nothing. A layer has no name: a surface calls it by its place in the
//! show, `A`, `B`, `C` and on. A surface shows one layer at a time, [`LayerSize`] columns of
//! it. A layer may hold more columns than the size; a surface does not show
//! them, and a later, larger size shows them again. No engine runs layers:
//! every engine keeps them with the show for its surfaces.

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::id::{BusId, ChannelId, DcaId, GroupRef, LayerId, MuteGroupId, StripRef};
use crate::strip::number_enum;

/// The most layers in a show.
pub const MAX_LAYERS: usize = 64;
/// The most columns in a layer: the largest [`LayerSize`].
pub const MAX_LAYER_COLUMNS: usize = 16;
/// The most columns in the main section ([`Layers::main`]).
pub const MAX_MAIN_COLUMNS: usize = 4;

number_enum!(
    /// The number of columns that a surface shows of a layer. CDDL
    /// `layer-size`.
    LayerSize: u8 {
        /// 8 columns.
        Eight = 8,
        /// 12 columns.
        Twelve = 12,
        /// 16 columns.
        Sixteen = 16,
    }
);

#[allow(clippy::derivable_impls, reason = "number_enum! derives no Default")]
impl Default for LayerSize {
    fn default() -> Self {
        Self::Twelve
    }
}

impl LayerSize {
    /// The number of columns.
    pub fn columns(self) -> usize {
        usize::from(self.get())
    }
}

/// One layer. CDDL `layer`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Layer {
    /// Key 0: the ID.
    #[n(0)]
    pub id: LayerId,
    /// Key 1: the columns from the left: a strip, a group, or nothing. At
    /// most [`MAX_LAYER_COLUMNS`]; columns past the end are empty.
    #[n(1)]
    pub columns: Vec<Option<LayerItem>>,
}

impl Layer {
    /// What column `index` holds, if anything.
    pub fn column(&self, index: usize) -> Option<LayerItem> {
        self.columns.get(index).copied().flatten()
    }
}

/// What one layer column holds: a strip or a group. The channel and bus
/// codes are those of [`StripRef`], so a layer of strips encodes as it did
/// before groups. CDDL `layer-item`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(flat)]
pub enum LayerItem {
    /// A channel.
    #[n(0)]
    Channel(#[n(0)] ChannelId),
    /// A bus.
    #[n(1)]
    Bus(#[n(0)] BusId),
    /// A DCA group.
    #[n(2)]
    Dca(#[n(0)] DcaId),
    /// A mute group.
    #[n(3)]
    MuteGroup(#[n(0)] MuteGroupId),
}

impl LayerItem {
    /// The strip, if the item is one.
    pub const fn strip(self) -> Option<StripRef> {
        match self {
            Self::Channel(id) => Some(StripRef::Channel(id)),
            Self::Bus(id) => Some(StripRef::Bus(id)),
            Self::Dca(_) | Self::MuteGroup(_) => None,
        }
    }

    /// The group, if the item is one.
    pub const fn group(self) -> Option<GroupRef> {
        match self {
            Self::Dca(id) => Some(GroupRef::Dca(id)),
            Self::MuteGroup(id) => Some(GroupRef::Mute(id)),
            Self::Channel(_) | Self::Bus(_) => None,
        }
    }
}

impl From<StripRef> for LayerItem {
    fn from(strip: StripRef) -> Self {
        match strip {
            StripRef::Channel(id) => Self::Channel(id),
            StripRef::Bus(id) => Self::Bus(id),
        }
    }
}

impl From<GroupRef> for LayerItem {
    fn from(group: GroupRef) -> Self {
        match group {
            GroupRef::Dca(id) => Self::Dca(id),
            GroupRef::Mute(id) => Self::MuteGroup(id),
        }
    }
}

/// One column of the main section: the columns that a surface pins at
/// the right of the layer. The channel and bus codes are those of
/// [`StripRef`]. CDDL `main-column`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum MainColumn {
    /// A channel.
    #[n(0)]
    Channel(#[n(0)] ChannelId),
    /// A bus.
    #[n(1)]
    Bus(#[n(0)] BusId),
    /// The cue column of the surface's cue bus.
    #[n(2)]
    Cue,
    /// The bus of the surface's active mix. Without a bus mix, the first
    /// main bus.
    #[n(3)]
    Mix,
}

impl MainColumn {
    /// The strip, if the column names one.
    pub const fn strip(self) -> Option<StripRef> {
        match self {
            Self::Channel(id) => Some(StripRef::Channel(id)),
            Self::Bus(id) => Some(StripRef::Bus(id)),
            Self::Cue | Self::Mix => None,
        }
    }
}

impl From<StripRef> for MainColumn {
    fn from(strip: StripRef) -> Self {
        match strip {
            StripRef::Channel(id) => Self::Channel(id),
            StripRef::Bus(id) => Self::Bus(id),
        }
    }
}

/// The layers of a show and the layer size. CDDL `layers`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Layers {
    /// Key 0: the number of columns that a surface shows.
    #[n(0)]
    pub size: LayerSize,
    /// Key 1: the layers, in operator order. At most [`MAX_LAYERS`].
    #[n(1)]
    pub layers: Vec<Layer>,
    /// Key 2: the operator's main section, left to right: 1 to
    /// [`MAX_MAIN_COLUMNS`] columns, none twice. `None` (absent) is the
    /// automatic main section: every main bus, then the cue column.
    #[cbor(n(2), default, skip_if = "Option::is_none")]
    pub main: Option<Vec<MainColumn>>,
}

impl Layers {
    /// True for the default: no layers at the default size. A show writes
    /// no layers section then.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
