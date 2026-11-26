//! The patch: backend I/O channels to channel sources, and buses, the cue
//! bus, channel direct outputs and tie lines (an input straight to an
//! output) to output channels; and the output alignment groups.
//!
//! The I/O channels are those of the active backend: the channels of the
//! local device, of the engine's Tunnel input and output endpoints, or of
//! its AES67 inputs and outputs, and from [`VIRTUAL_BASE`] the host's
//! player and recorder tracks. A stereo object uses two I/O channels: the
//! patched one and the next.

use minicbor::{Decode, Encode};

use crate::cue::CueId;
use crate::id::{AlignmentGroupId, BusId, ChannelId};
use crate::strip::SourceSide;

/// The first I/O channel of the host's virtual devices. A PC host plays
/// its player tracks into the inputs from here and records the outputs
/// from here on its recorder tracks. The channels of the clock are below
/// it: a backend has at most 128 channels each way.
pub const VIRTUAL_BASE: u16 = 128;

/// A 0-based input or output channel of the active backend, or from
/// [`VIRTUAL_BASE`] of the host's virtual devices. CDDL `io-channel`.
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
    /// A cue bus (stereo). Cue A is `[1]` in the document, as before Cue B.
    #[n(1)]
    Cue(#[cbor(n(0), skip_if = "crate::cue::is_cue_a")] CueId),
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
    /// A tie line: one engine input channel, mono and bit-exact, with no
    /// channel, gain or processing between. It is outside output
    /// compensation: it plays at the engine's minimum latency (one block),
    /// whatever the alignment group of its output.
    #[n(3)]
    Tie(#[n(0)] IoChannel),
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

/// An output fed by a bus, the cue bus, a channel or a tie line. CDDL
/// `output-patch`.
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
    /// Key 2: the alignment group of the output, or `None`: the default
    /// group. Absent in the document for the default group.
    #[n(2)]
    pub group: Option<AlignmentGroupId>,
}

impl OutputPatch {
    /// An output of `source` from `output`, in the default group.
    pub const fn new(source: OutputSource, output: IoChannel) -> Self {
        Self {
            source,
            output,
            group: None,
        }
    }
}

/// The most alignment groups that a show holds, beside the default group.
pub const MAX_ALIGNMENT_GROUPS: usize = 16;

/// The largest fixed latency of an alignment group, in µs: 100 ms.
pub const MAX_FIXED_LATENCY_US: u32 = 100_000;

/// A named set of outputs that the engine aligns among themselves
/// (architecture section 5, "Alignment groups"). Outputs name their group
/// ([`OutputPatch::group`]). CDDL `alignment-group`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct AlignmentGroup {
    /// Key 0: the ID.
    #[n(0)]
    pub id: AlignmentGroupId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the fixed latency of the group, in µs, at most
    /// [`MAX_FIXED_LATENCY_US`], or `None`: automatic. It covers the one
    /// block of engine latency and the compensated path, not the AES67
    /// receive delay.
    #[n(2)]
    pub fixed_us: Option<u32>,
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
    /// Key 2: the alignment groups, in operator order, at most
    /// [`MAX_ALIGNMENT_GROUPS`]. An output that names none is in the
    /// default group. Absent in the document while empty.
    #[cbor(n(2), skip_if = "Vec::is_empty")]
    pub groups: Vec<AlignmentGroup>,
    /// Key 3: the fixed latency of the default group, in µs, as
    /// [`AlignmentGroup::fixed_us`]. Absent: automatic.
    #[n(3)]
    pub default_fixed_us: Option<u32>,
}

impl Patch {
    /// The alignment group `id`.
    ///
    /// # Errors
    ///
    /// [`crate::ModelError::NotFound`] if the patch has no such group.
    pub fn group(&self, id: AlignmentGroupId) -> Result<&AlignmentGroup, crate::ModelError> {
        self.groups
            .iter()
            .find(|group| group.id == id)
            .ok_or(crate::ModelError::NotFound(
                crate::ObjectRef::AlignmentGroup(id),
            ))
    }
}
