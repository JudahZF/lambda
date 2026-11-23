//! Engine responses to requests.

use lambda_model::{ModelError, ObjectRef, PluginRef, PluginState, Show, ShowId};
use minicbor::decode::{Decoder, Error as DecodeError};
use minicbor::{Decode, Encode};

use crate::capabilities::DspLoad;
use crate::plugin::PluginParam;
use crate::request::Chunk;

/// The revision of the running show within one [`crate::RunId`]. It
/// increases by one per commit, structural or parameter. It is not stored
/// in the show document. Revisions from different runs cannot be compared.
/// CDDL `revision`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(transparent)]
pub struct Revision(#[n(0)] pub u64);

impl Revision {
    /// The revision after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// The reply to an admitted transaction. CDDL `accepted`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Accepted {
    /// Key 0: the new revision.
    #[n(0)]
    pub revision: Revision,
    /// Key 1: the DSP use of the new graph.
    #[n(1)]
    pub load: DspLoad,
    /// Key 2: the engine latency of the new graph, in samples.
    #[n(2)]
    pub latency: u32,
}

/// An engine limit that a transaction breaks. CDDL `limit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum Limit {
    /// The DSP budget, in nanoseconds per block.
    #[n(0)]
    DspBudget,
    /// The I/O channels of the backend.
    #[n(1)]
    IoChannels,
    /// The input connections of a bus.
    #[n(3)]
    BusInputs,
    /// The system rate.
    #[n(4)]
    Rate,
    /// AES67: the show uses the AES67 clock and the engine does not run
    /// AES67. Needed 1, available 0.
    #[n(5)]
    Aes67,
    /// Racks: the rack count, at most the worker ABI's 64.
    #[n(6)]
    Racks,
    /// The plug-ins in one rack, at most the worker ABI's 8.
    #[n(7)]
    RackPlugins,
    /// The block size for racks, in frames: at most the worker ABI's 256.
    #[n(8)]
    RackBlock,
    /// A rack's plug-in platform is not qualified at this block size.
    /// Needed: the block size; available: 0.
    #[n(9)]
    PluginPlatform,
    /// A rack's worker window, in nanoseconds: needed is
    /// (segments − 1) × hop margin + the measured floor.
    #[n(10)]
    RackWindow,
    /// Plug-in worker processes (one per rack segment) against the cap.
    #[n(11)]
    PluginWorkers,
    /// The plug-in core set: the show has racks, and no core is set for
    /// plug-in workers. Needed 1, available 0.
    #[n(12)]
    PluginCores,
    /// VM ports: the show has more racks in the Windows plug-in VM than
    /// the VM has live ports (configured, less the dead ones).
    #[n(13)]
    VmPorts,
    /// A rack's worker window, in nanoseconds, with the measured costs of
    /// its plug-ins: needed is (segments − 1) × hop margin + the floor +
    /// the stored costs with their margin. The objects are the plug-ins
    /// with a stored cost.
    #[n(14)]
    PluginCost,
    /// The show's snapshot, or the change's delta, in encoded bytes: at
    /// most [`crate::MAX_MESSAGE_BYTES`], so that every client can still
    /// subscribe and follow.
    #[n(15)]
    Message,
    /// A bus in a format that the engine does not run
    /// ([`crate::Capabilities::bus_formats`]): needed is the format code
    /// (its channel count), available the largest code that the engine
    /// runs. The object is the bus. The engine never folds it silently.
    #[n(35)]
    BusFormat,
}

/// One reason for a rejection. CDDL `reason`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Reason {
    /// Key 0: the limit.
    #[n(0)]
    pub limit: Limit,
    /// Key 1: what the transaction needs, in the limit's unit.
    #[n(1)]
    pub needed: u64,
    /// Key 2: what the engine has.
    #[n(2)]
    pub available: u64,
    /// Key 3: the objects that the operator must change.
    #[n(3)]
    pub objects: Vec<ObjectRef>,
}

/// The reply to a transaction that does not fit. The running graph is
/// unchanged. CDDL `rejected`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Rejected {
    /// Key 0: the revision of the running show.
    #[n(0)]
    pub revision: Revision,
    /// Key 1: the reasons, at least one.
    #[cbor(n(1), decode_with = "non_empty")]
    pub reasons: Vec<Reason>,
}

/// Decodes an array with at least one element.
fn non_empty<'b, Ctx, T: Decode<'b, Ctx>>(
    d: &mut Decoder<'b>,
    ctx: &mut Ctx,
) -> Result<Vec<T>, DecodeError> {
    let position = d.position();
    let items: Vec<T> = Decode::decode(d, ctx)?;
    if items.is_empty() {
        Err(DecodeError::message("array must have at least one element").at(position))
    } else {
        Ok(items)
    }
}

/// The reply to a subscription. CDDL `subscribed`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Subscribed {
    /// Key 0: the revision of the running show.
    #[n(0)]
    pub revision: Revision,
    /// Key 1: the running show, if the client asked for a snapshot, its run
    /// ID differs, or its revision is past the history. Absent when deltas
    /// replay. Its plug-in states are by reference: a client that needs
    /// the bytes fetches them ([`crate::PluginRequest::GetState`]).
    #[n(1)]
    pub snapshot: Option<Box<Show>>,
}

/// A stored show. CDDL `show-entry`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ShowEntry {
    /// Key 0: the ID.
    #[n(0)]
    pub id: ShowId,
    /// Key 1: the name.
    #[n(1)]
    pub name: String,
}

/// Why a request failed for a reason outside the model. CDDL `failure`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum Failure {
    /// No stored show has the ID.
    #[n(0)]
    ShowNotFound,
    /// The show store failed.
    #[n(1)]
    Storage,
    /// An upload chunk does not follow the previous one, or a download
    /// offset is past the end.
    #[n(2)]
    ChunkOrder,
    /// An uploaded document is not a show of a supported format version,
    /// or a saved preset is not valid.
    #[n(3)]
    BadDocument,
    /// A request contains a value this engine does not support.
    #[n(4)]
    Unsupported,
    /// The engine is not in control: it follows the other engine of its
    /// protected group. It refuses requests that change the running show,
    /// and `HandOver`.
    #[n(5)]
    NotInControl,
    /// The engine has no redundancy role.
    #[n(6)]
    NotProtected,
    /// The Tunnel master has not switched the group to the engine that
    /// claims control. It asks again.
    #[n(7)]
    NotSwitched,
    /// The engine could not send the request to the Tunnel master.
    #[n(8)]
    NoMaster,
    /// No preset has the ID.
    #[n(9)]
    PresetNotFound,
    /// The request would change a factory preset, or save a preset as one.
    #[n(10)]
    ReadOnly,
    /// Go has no next scene, or Undo has no recall to take back. Nothing
    /// changed.
    #[n(11)]
    NothingToRecall,
    /// The host has no Windows plug-in VM.
    #[n(12)]
    NoVm,
    /// The host could not reach the VM: no QMP answer, and the request
    /// file could not be written.
    #[n(13)]
    VmControl,
    /// The answer does not fit one message ([`crate::MAX_MESSAGE_BYTES`]).
    /// The server sends this in its place.
    #[n(14)]
    TooLarge,
    /// The engine does not have the plug-in state that the request or an
    /// edit names by hash. Upload it first ([`crate::PluginRequest::PutState`]).
    #[n(15)]
    StateNotFound,
    /// The engine holds as many partial uploads of all clients as it takes
    /// (`UPLOAD_BYTES` by their declared totals). Nothing started; try
    /// again later.
    #[n(44)]
    UploadBusy,
    /// The upload had no chunk for 30 s, and its bytes went. Start again
    /// at offset 0.
    #[n(45)]
    UploadExpired,
}

/// The engine's response to a request. CDDL `response`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum Response {
    /// Done, with no change to the running show (save, an upload chunk, a
    /// delete, a rename of a stored show that is not running, a preset
    /// save, rename or delete).
    #[n(0)]
    Done,
    /// Committed with no admission (parameter sets, scene requests, show
    /// load, new show, save as, a rename of the running show), at this
    /// revision.
    #[n(1)]
    Committed(#[n(0)] Revision),
    /// A transaction is admitted and committed.
    #[n(2)]
    Accepted(#[n(0)] Accepted),
    /// A transaction does not fit the engine.
    #[n(3)]
    Rejected(#[n(0)] Rejected),
    /// The request breaks a model rule. Nothing changed.
    #[n(4)]
    Invalid {
        /// The revision of the running show.
        #[n(0)]
        revision: Revision,
        /// The rule.
        #[n(1)]
        error: ModelError,
    },
    /// A structural change (`Change::Edits` or `Change::Show`) was committed
    /// after the transaction's `base`. The engine records the revision of
    /// the last structural commit. Parameter commits alone do not make a
    /// transaction stale. Carries the current revision. Nothing changed.
    #[n(5)]
    Stale(#[n(0)] Revision),
    /// The subscription is in place.
    #[n(6)]
    Subscribed(#[n(0)] Subscribed),
    /// The stored shows.
    #[n(7)]
    ShowList(#[n(0)] Vec<ShowEntry>),
    /// A chunk of a stored show.
    #[n(8)]
    ShowChunk(#[n(0)] Chunk),
    /// The request failed.
    #[n(9)]
    Failed(#[n(0)] Failure),
    /// The plug-ins that the engine can load.
    #[n(10)]
    Plugins(#[n(0)] Vec<PluginRef>),
    /// The parameters of a plug-in.
    #[n(11)]
    PluginParams(#[n(0)] Vec<PluginParam>),
    /// A plug-in state by reference: the state of an instance
    /// ([`crate::PluginRequest::State`]), or an uploaded state
    /// ([`crate::PluginRequest::PutState`]). An edit names it with this
    /// value.
    #[n(12)]
    PluginState(#[n(0)] PluginState),
    /// The engine in control released control to the engine that claimed
    /// it. It accepts no edits after this revision, its last.
    #[n(13)]
    Released(#[n(0)] Revision),
    /// The other engine of the protected group is not ready, for these
    /// reasons. Empty: it sent no status, so it does not follow this
    /// engine.
    #[n(14)]
    PeerNotReady(#[n(0)] Vec<crate::NotReady>),
    /// The host settings, after a read or a change. For a change, `effects`
    /// has one entry per change, in order; for a read it is empty.
    #[n(15)]
    HostSettings {
        /// The settings.
        #[n(0)]
        settings: Box<crate::HostSettings>,
        /// When each change takes effect.
        #[n(1)]
        effects: Vec<crate::HostEffect>,
    },
    /// The host refused a settings change, for this reason. Nothing
    /// changed.
    #[n(16)]
    HostRefused(#[n(0)] String),
    /// One page of a preset list.
    #[n(17)]
    PresetList(#[n(0)] crate::PresetPage),
    /// One preset, with its content: the export.
    #[n(18)]
    Preset(#[n(0)] Box<lambda_model::Preset>),
    /// The picture of a plug-in's window since the client's last one
    /// ([`crate::PluginRequest::Picture`]).
    #[n(19)]
    Picture(#[n(0)] Box<crate::Picture>),
    /// A chunk of a plug-in state ([`crate::PluginRequest::GetState`]).
    #[n(20)]
    StateChunk(#[n(0)] Chunk),
}
