//! Client requests.

use lambda_model::{Edit, FxId, ParamSet, Ramp, RecallScope, SceneId, ShowId, Starter, StripRef};
use minicbor::decode::{Decoder, Error as DecodeError};
use minicbor::{Decode, Encode};

use crate::{PluginRequest, Revision, RunId, SpectrumTap};

/// A request ID, chosen by the client. The response echoes it. CDDL
/// `request-id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(transparent)]
pub struct RequestId(#[n(0)] pub u32);

/// The state that a subscription asks for. CDDL `state-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum StateMode {
    /// No show state.
    #[default]
    #[n(0)]
    Off,
    /// A snapshot of the running show, then deltas.
    #[n(1)]
    Snapshot,
    /// The deltas after `revision`, from the engine's bounded history.
    /// If `run` differs from the current run ID, or the history does not
    /// reach back that far, the engine sends a snapshot, then deltas.
    #[n(2)]
    Since {
        /// The run ID received in the engine hello.
        #[n(0)]
        run: RunId,
        /// The last revision received in that run.
        #[n(1)]
        revision: Revision,
    },
}

/// What a client wants to receive. A new subscription replaces the earlier
/// one. The default asks for nothing. CDDL `subscribe`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent key on the wire"
)]
pub struct Subscribe {
    /// Key 0: show state.
    #[n(0)]
    pub state: StateMode,
    /// Key 1: the strips to meter. Empty: no meters.
    #[n(1)]
    pub meters: Vec<StripRef>,
    /// Key 2: true for telemetry.
    #[n(2)]
    pub telemetry: bool,
    /// Key 3: true for the MIDI messages that the engine's inputs receive,
    /// for MIDI learn.
    #[n(3)]
    pub midi: bool,
    /// Key 4: the FX instances whose detail meters the client wants
    /// ([`crate::FxMeters`]): for the view of one or a few effects.
    #[cbor(n(4), default, skip_if = "Vec::is_empty")]
    pub fx: Vec<FxId>,
    /// Key 5: true for the cue bus meter.
    #[cbor(n(5), default, skip_if = "std::ops::Not::not")]
    pub cue: bool,
    /// Key 6: true for the output meters.
    #[cbor(n(6), default, skip_if = "std::ops::Not::not")]
    pub outputs: bool,
    /// Key 7: the tap whose spectrum the client wants ([`crate::Spectrum`]).
    #[n(7)]
    pub spectrum: Option<SpectrumTap>,
}

/// Structural edits that commit together or not at all. CDDL
/// `transaction`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Transaction {
    /// Key 0: the revision of the show that the client edited. The engine
    /// records the revision of the last structural commit (`Change::Edits`
    /// or `Change::Show`). It rejects this transaction as stale only if
    /// that revision is after `base`; parameter commits do not make it stale.
    #[n(0)]
    pub base: Revision,
    /// Key 1: the edits, in order.
    #[n(1)]
    pub edits: Vec<Edit>,
}

/// The largest chunk of a show transfer, in bytes.
pub const MAX_CHUNK: usize = 65_536;

/// Maximum show document accepted by a chunked upload (16 MiB).
pub const MAX_SHOW_BYTES: u64 = 16 * 1024 * 1024;

/// Part of a show document in transfer. CDDL `chunk`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Chunk {
    /// Key 0: the byte offset of `data` in the document.
    #[n(0)]
    pub offset: u64,
    /// Key 1: the document size in bytes.
    #[n(1)]
    pub total: u64,
    /// Key 2: the bytes, at most [`MAX_CHUNK`].
    #[cbor(
        n(2),
        encode_with = "minicbor::bytes::encode",
        decode_with = "chunk_data"
    )]
    pub data: Vec<u8>,
}

/// Decodes chunk data of at most [`MAX_CHUNK`] bytes.
fn chunk_data<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<Vec<u8>, DecodeError> {
    let position = d.position();
    let bytes = d.bytes()?;
    if bytes.len() <= MAX_CHUNK {
        Ok(bytes.to_vec())
    } else {
        Err(DecodeError::message("chunk is larger than the maximum").at(position))
    }
}

/// A request about stored shows. CDDL `show-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ShowRequest {
    /// Lists the stored shows.
    #[n(0)]
    List,
    /// Makes a stored show the running show.
    #[n(1)]
    Load(#[n(0)] ShowId),
    /// Stores the running show under its ID.
    #[n(2)]
    Save,
    /// Sends the next chunk of a show document to store. Chunks come in
    /// order, from offset 0. The engine stores the show after the last one.
    #[n(3)]
    Upload(#[n(0)] Chunk),
    /// Asks for the chunk of a stored show that starts at `offset`.
    #[n(4)]
    Download {
        /// The show.
        #[n(0)]
        show: ShowId,
        /// The byte offset.
        #[n(1)]
        offset: u64,
    },
    /// Makes a new show the running show, as `Load` does. The new show has
    /// a new ID, the running show's rate and clock, and the content of
    /// `starter` for the engine's current I/O channels.
    #[n(5)]
    New {
        /// The name.
        #[n(0)]
        name: String,
        /// The content.
        #[n(1)]
        starter: Starter,
    },
    /// Gives the running show a new ID and this name, and stores it. The
    /// stored show with the old ID stays.
    #[n(6)]
    SaveAs {
        /// The new name.
        #[n(0)]
        name: String,
    },
    /// Removes a stored show. The running show does not change, also when
    /// it has this ID.
    #[n(7)]
    Delete(#[n(0)] ShowId),
    /// Renames a stored show. When the running show has this ID, it is
    /// renamed too, as `Edit::RenameShow` does.
    #[n(8)]
    Rename {
        /// The stored show.
        #[n(0)]
        show: ShowId,
        /// The new name.
        #[n(1)]
        name: String,
    },
}

/// A request about scenes. The engine turns it into edits or parameter
/// sets and broadcasts them as deltas. CDDL `scene-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum SceneRequest {
    /// Captures the running show into a new scene.
    #[n(0)]
    Store {
        /// The ID of the new scene.
        #[n(0)]
        id: SceneId,
        /// The scene number.
        #[n(1)]
        number: u16,
        /// The name.
        #[n(2)]
        name: String,
        /// The ramp time.
        #[n(3)]
        ramp: Ramp,
        /// What the scene stores and recalls.
        #[n(4)]
        scope: RecallScope,
    },
    /// Captures the running show into an existing scene, with its scope.
    #[n(1)]
    Update(#[n(0)] SceneId),
    /// Recalls a scene. The engine runs the ramps.
    #[n(2)]
    Recall(#[n(0)] SceneId),
    /// Sets the scope of a scene. Its stored values do not change.
    #[n(3)]
    Scope {
        /// The scene.
        #[n(0)]
        scene: SceneId,
        /// The new scope.
        #[n(1)]
        scope: RecallScope,
    },
    /// Sets the show's recall safes.
    #[n(4)]
    Safes(#[n(0)] RecallScope),
}

/// A client request. CDDL `request`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum Request {
    /// Sets what the client receives.
    #[n(0)]
    Subscribe(#[n(0)] Subscribe),
    /// Structural edits. They need admission.
    #[n(1)]
    Transaction(#[n(0)] Transaction),
    /// Parameter sets. They need no admission and apply at the next block.
    /// All apply or none.
    #[n(2)]
    Set(#[n(0)] Vec<ParamSet>),
    /// A show request.
    #[n(3)]
    Show(#[n(0)] ShowRequest),
    /// A scene request.
    #[n(4)]
    Scene(#[n(0)] SceneRequest),
    /// A plug-in request: the catalogue, a parameter list or a state.
    /// Plug-in parameter values change with [`Request::Set`].
    #[n(5)]
    Plugin(#[n(0)] PluginRequest),
    /// Asks the Tunnel master to switch the protected group to the other
    /// engine (Tunnel `ProtectSelect`). Only the engine in control accepts
    /// it, and only while the other engine is ready. Answer: `Done` once
    /// the request is sent to the master.
    #[n(6)]
    HandOver,
    /// A request between the two engines of a protected group.
    #[n(7)]
    Peer(#[n(0)] PeerRequest),
}

/// A request from the engine that follows to the engine in control of a
/// protected group (architecture section 8.8). CDDL `peer-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum PeerRequest {
    /// The follower's state. It sends one after each change. Answer:
    /// `Done`.
    #[n(0)]
    Status(#[n(0)] PeerStatus),
    /// The Tunnel master switched the group to the follower: it asks the
    /// engine in control to stop edits. Answer: `Released` with the last
    /// revision, `PeerNotReady` while the last status is not ready at the
    /// current revision, or `Failed(NotSwitched)`.
    #[n(1)]
    Claim,
}

/// The state of the engine that follows. CDDL `peer-status`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PeerStatus {
    /// Key 0: the run and the revision of the engine in control that the
    /// follower's show is at. Absent while it is not synced.
    #[n(0)]
    pub synced: Option<(RunId, Revision)>,
    /// Key 1: why the follower is not ready. Empty: it is ready.
    #[n(1)]
    pub not_ready: Vec<crate::NotReady>,
}
