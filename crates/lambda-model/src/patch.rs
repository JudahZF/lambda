//! The patch: backend I/O channels to channel sources, and buses, the cue
//! bus and channel direct outputs to output channels.
//!
//! The I/O channels are those of the active backend: the channels of the
//! local device, of the engine's Tunnel input and output endpoints, or of
//! its AES67 inputs and outputs. A stereo object uses two I/O channels: the
//! patched one and the next.

use minicbor::{Decode, Encode};

use crate::id::{BusId, ChannelId};
use crate::strip::SourceSide;

/// A 0-based input or output channel of the active backend. CDDL
/// `io-channel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(transparent)]
pub struct IoChannel(#[n(0)] pub u16);

/// Source A or B of a channel, fed from backend inputs. CDDL
/// `input-patch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct InputPatch {
    /// Key 0: the channel.
    #[n(0)]
    pub channel: ChannelId,
    /// Key 1: source A or B.
    #[n(1)]
    pub side: SourceSide,
    /// Key 2: the first input channel. A stereo channel also takes the
    /// next one.
    #[n(2)]
    pub input: IoChannel,
}

/// An object that can feed outputs. CDDL `output-source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum OutputSource {
    /// A bus.
    #[n(0)]
    Bus(#[n(0)] BusId),
    /// The cue bus (stereo).
    #[n(1)]
    Cue,
    /// The direct output of a channel, at the channel's width. It is never
    /// panned.
    #[n(2)]
    Direct {
        /// The channel.
        #[n(0)]
        channel: ChannelId,
        /// Where the output takes the channel's signal.
        #[n(1)]
        tap: DirectTap,
    },
}

/// Where a channel direct output takes its signal. CDDL `direct-tap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum DirectTap {
    /// After trim, polarity and alignment, before the inserts.
    #[n(0)]
    PreInsert,
    /// After the inserts, before mute and the fader.
    #[n(1)]
    PreFader,
    /// After mute and the fader, before pan.
    #[n(2)]
    PostFader,
}

impl DirectTap {
    /// Every tap, in signal order.
    pub const ALL: [Self; 3] = [Self::PreInsert, Self::PreFader, Self::PostFader];
}

/// An output fed by a bus, the cue bus or a channel. CDDL `output-patch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct OutputPatch {
    /// Key 0: the source.
    #[n(0)]
    pub source: OutputSource,
    /// Key 1: the first output channel. A stereo source also feeds the
    /// next one. One output channel has at most one source.
    #[n(1)]
    pub output: IoChannel,
}

/// The patch of a show. CDDL `patch`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Patch {
    /// Key 0: the channel sources, at most one per channel and side.
    #[n(0)]
    pub inputs: Vec<InputPatch>,
    /// Key 1: the outputs.
    #[n(1)]
    pub outputs: Vec<OutputPatch>,
}
