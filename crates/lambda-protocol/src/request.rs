//! Client requests.

use lambda_model::{
    ClockSource, CueId, CueListId, Edit, FxId, ListCueId, LoudnessTap, ParamSet, Ramp, RecallScope,
    SceneId, SceneSet, ShowId, Starter, StripRef,
};
use minicbor::decode::{Decoder, Error as DecodeError};
use minicbor::{Decode, Encode};

use crate::{
    EditorInput, LoudnessRequest, PluginRequest, PresetRequest, Revision, RunId, SpectrumTap,
};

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
    /// Key 7: the taps whose spectra the client wants
    /// ([`crate::Spectrum`]), at most [`crate::CLIENT_SPECTRA`]: an effect
    /// view's before and after. The engine reads no more than that.
    #[cbor(n(7), default, skip_if = "Vec::is_empty")]
    pub spectra: Vec<SpectrumTap>,
    /// Key 8: key listen: the FX instance whose side-chain key, after its
    /// key filter, the client hears on the cue bus in place of the solos.
    /// For the view of that instance. The engine takes the listen of the
    /// first client in client order; it ends with a subscription without
    /// it or when the client goes.
    #[n(8)]
    pub listen: Option<FxId>,
    /// Key 12: true for the meters of every metered tap of the show
    /// ([`crate::LoudnessMeter`]).
    #[cbor(n(12), default, skip_if = "std::ops::Not::not")]
    pub loudness: bool,
    /// Key 13: the metered tap whose goniometer the client wants
    /// ([`crate::Goniometer`]). A tap that the show does not meter sends
    /// none.
    #[n(13)]
    pub goniometer: Option<LoudnessTap>,
    /// Key 14: the cue bus of this client: its cue meter (key 5), its key
    /// listen (key 8), its clear solo and its talkback dim act on it. The
    /// client's solo buttons set the solos of this bus. Absent: Cue A.
    #[cbor(n(14), default, skip_if = "CueId::is_a")]
    pub cue_bus: CueId,
}

/// Structural edits that commit together or not at all. CDDL
/// `transaction`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Transaction {
    /// Key 0: the revision of the show that the client edited. The engine
    /// records the revision of the last structural commit (`Change::Edits`,
    /// `Change::Combined` or `Change::Show`). It rejects this transaction as stale only if
    /// that revision is after `base`; parameter commits do not make it stale.
    #[n(0)]
    pub base: Revision,
    /// Key 1: the edits, in order.
    #[n(1)]
    pub edits: Vec<Edit>,
}

/// The largest chunk of a show or state transfer, in bytes.
pub const MAX_CHUNK: usize = 65_536;

/// The largest show document that the engine stores, loads, sends or takes
/// in a chunked upload: 256 MiB. A show document holds its plug-in states'
/// bytes, at most [`lambda_model::MAX_SHOW_STATE_BYTES`] (120 MiB), and its
/// scene data, at most [`lambda_model::MAX_SHOW_SCENE_BYTES`] (128 MiB);
/// the rest of the show fits one message (1 MiB).
pub const MAX_SHOW_BYTES: u64 = 256 * 1024 * 1024;

/// Part of a show document, a plug-in state, or an installer for the VM,
/// in transfer. CDDL `chunk`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Chunk {
    /// Key 0: the byte offset of `data` in the document.
    #[n(0)]
    pub offset: u64,
    /// Key 1: the size of the whole document or file in bytes.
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
    /// Lists the autosave generations of the running show that the engine
    /// keeps, newest first. Answer: `Autosaves`.
    #[n(80)]
    Autosaves,
    /// Makes the autosave with this content hash
    /// ([`crate::AutosaveEntry::hash`]) the running show, as `Load` does.
    /// Generations move as the engine writes new ones, so the hash, not the
    /// number, names the one that the operator picked.
    /// `Failed(AutosaveGone)` when no generation has it any more.
    #[n(81)]
    LoadAutosave(#[n(0)] lambda_model::StateHash),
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
    /// Recalls a scene. The engine runs the ramps, makes it the last
    /// scene and makes the scene after it the next scene.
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
    /// Recalls the next scene (`ScenePointers::next`) as `Recall` does;
    /// with a cue list active, its next cue. A sender that shows the next
    /// scene names it (with a list active it sends `GoCue`, and a named
    /// scene answers `NotNext`): when the next scene is
    /// another one (another client, a cue or an earlier Go moved it), the
    /// engine answers `Failed(NotNext)`. `None` recalls the next scene,
    /// whichever it is (a MIDI or OSC cue, a soft key). With no next scene
    /// the answer is `Failed(NothingToRecall)`. Nothing changes on a
    /// failure.
    #[n(5)]
    Go(#[n(0)] Option<SceneId>),
    /// Moves the next scene one scene up in number order, with no recall.
    /// From none it goes to the first scene; past the last, to none.
    #[n(6)]
    Next,
    /// Moves the next scene one scene down in number order, with no
    /// recall. From none it goes to the last scene; it stays on the first.
    #[n(7)]
    Previous,
    /// Makes a scene the next scene, or clears the next scene. Next,
    /// Previous and `SetNext` answer `Done` when the next scene stays.
    #[n(8)]
    SetNext(#[n(0)] Option<SceneId>),
    /// Takes back the last recall (by `Recall` or `Go`, from any client,
    /// MIDI or OSC): the values that it changed go back to their values
    /// just before it, over the scene's ramp time, and the pointers go
    /// back. Values that changed after the recall go back too. One level:
    /// a second Undo fails. `Failed(NothingToRecall)` when there is no
    /// recall to take back (`ScenePointers::undo` is false).
    #[n(9)]
    Undo,
    /// Copies the scope of a scene to the scenes of a set. Locked scenes
    /// and the scene itself are skipped; no body changes.
    #[n(10)]
    CopyScope {
        /// The scene whose scope is copied.
        #[n(0)]
        from: SceneId,
        /// The scenes that get it.
        #[n(1)]
        to: SceneSet,
    },
    /// Stores the current values of part of the mix into scenes, keeping
    /// every other stored value (`lambda_model::Capture`): Capture of a
    /// group or a strip row, Update across scenes, Update FX in scenes.
    /// The engine rewrites the bodies on its storage thread and commits the
    /// new heads as one change; the answer comes then. `Stale` when a scene
    /// changed meanwhile; nothing changed then.
    #[n(11)]
    Capture(#[n(0)] SceneCapture),
    /// Makes a cue list the active list, with its first cue next, or ends
    /// the active list (`None`): Go, Next and Previous follow scene
    /// numbers again.
    #[n(12)]
    ActivateList(#[n(0)] Option<CueListId>),
    /// Makes a cue of the active list the next cue. `Failed(NotInList)`
    /// with no active list or a cue that it does not hold.
    #[n(13)]
    SetNextCue(#[n(0)] ListCueId),
    /// Recalls the next cue of the active list as `Go` does, only if
    /// `list` is the active list, `cue` its next cue and `scene` that
    /// cue's scene: a client that shows the next cue names what it shows,
    /// as `Go` names the next scene with no list. Else `Failed(NotNext)`,
    /// and nothing changes. A scene that a list holds twice cannot pass for
    /// the other cue, and a cue that now names another scene does not
    /// pass.
    #[n(14)]
    GoCue {
        /// The active list.
        #[n(0)]
        list: CueListId,
        /// Its next cue.
        #[n(1)]
        cue: ListCueId,
        /// The scene of that cue.
        #[n(2)]
        scene: SceneId,
    },
}

/// What a guarded Go names: the next scene with no active list, or the
/// active list and its next cue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoGuard {
    /// No guard: whatever is next (MIDI, OSC, a surface without a
    /// display).
    None,
    /// `Go` with a scene ID.
    Scene(SceneId),
    /// `GoCue`: the list, its cue and the cue's scene.
    Cue(CueListId, ListCueId, SceneId),
}

/// The scene that a Go with `guard` recalls in `show`
/// (`Show::next_scene`): `NothingToRecall` with no next scene, `NotNext`
/// when the guard names another scene or cue, or a cue whose scene is now
/// another one, or names a scene while a list is active, or a cue while
/// none is.
///
/// # Errors
///
/// The failure, when the Go recalls nothing.
pub fn go_scene(show: &lambda_model::Show, guard: GoGuard) -> Result<SceneId, crate::Failure> {
    let pointers = show.pointers;
    let next = show.next_scene().ok_or(crate::Failure::NothingToRecall)?;
    let holds = match guard {
        GoGuard::None => true,
        GoGuard::Scene(scene) => pointers.list.is_none() && scene == next,
        GoGuard::Cue(list, cue, scene) => {
            pointers.list == Some(list) && pointers.cue == Some(cue) && scene == next
        }
    };
    if holds {
        Ok(next)
    } else {
        Err(crate::Failure::NotNext)
    }
}

/// What Go will do, as a client that shows it sends it: the next cue of
/// the active list (`GoCue`), or with no active list the next scene
/// (`Go` with its ID). `None` when there is nothing to recall.
pub fn guarded_go(show: &lambda_model::Show) -> Option<SceneRequest> {
    let pointers = show.pointers;
    let scene = show.next_scene()?;
    Some(match (pointers.list, pointers.cue) {
        (Some(list), Some(cue)) => SceneRequest::GoCue { list, cue, scene },
        _ => SceneRequest::Go(Some(scene)),
    })
}

/// What a [`SceneRequest::Capture`] stores, and where. CDDL
/// `scene-capture`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SceneCapture {
    /// Key 0: the part of the mix: strips and groups, or one FX rule.
    #[n(0)]
    pub part: RecallScope,
    /// Key 1: the scenes. A list refuses a locked scene (`SceneLocked`);
    /// a range or every scene skips them.
    #[n(1)]
    pub scenes: SceneSet,
    /// Key 2: relative to this scene: each level moves by its change
    /// since this scene's value, and nothing else changes. Absent:
    /// absolute.
    #[cbor(n(2), default, skip_if = "Option::is_none")]
    pub reference: Option<SceneId>,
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
    /// A request about the engine's host: its settings, its devices, its
    /// plug-ins or a new session. The host answers it, not the engine. An
    /// engine that follows in a protected group accepts it.
    #[n(8)]
    Host(#[n(0)] HostRequest),
    /// A request about the engine's presets. It does not change the running
    /// show: an engine that follows in a protected group answers it.
    #[n(9)]
    Preset(#[n(0)] PresetRequest),
    /// Turns every solo of the sender's cue bus ([`Subscribe::cue_bus`];
    /// Cue A for the host) off, in one delta. Answer: `Committed`, with
    /// the current revision and no delta when no strip is soloed on it.
    #[n(10)]
    ClearSolo,
    /// Starts, stops or resets the meters of a metered tap.
    #[n(14)]
    Loudness(#[n(0)] LoudnessRequest),
    /// Structural edits, then parameter sets, as one change: a paste, a
    /// preset or a template recall. The sets act on the show after the
    /// edits. The engine checks and admits the two together, then commits
    /// both as one revision and one delta (`Change::Combined`) or neither.
    /// Answer as for a transaction: `Accepted` with that revision.
    #[n(15)]
    Changes {
        /// The edits and their base revision.
        #[n(0)]
        transaction: Transaction,
        /// The parameter sets.
        #[n(1)]
        sets: Vec<ParamSet>,
    },
    /// Starts the virtual soundcheck (true) or returns to live (false).
    /// The engine makes the change from the running show
    /// (`Show::soundcheck_start`, `Show::soundcheck_return`): one
    /// `Change::Combined` that keeps or restores each channel's source and
    /// switches the sources. Start names the B patch of each channel that
    /// its preview switches, with the number of inputs the channel takes
    /// (`Show::soundcheck_preview`), in channel order; the engine refuses
    /// with `Failed(PatchChanged)` when its own list differs.
    /// Return names none. Answer: `Committed` with its revision (the
    /// current one, with no change, when the mode already is so), or the
    /// refusal of the change.
    #[n(16)]
    Soundcheck(#[n(0)] bool, #[n(1)] Vec<lambda_model::StartSource>),
    /// Puts the channels on source A or B: the engine resolves it when it
    /// commits, with `Show::all_to` (each channel with a patch on that side
    /// that does not stay live). Answer: `Committed`, with no change when
    /// every such channel is on the side already; `Failed(Soundcheck)`
    /// while the virtual soundcheck is on.
    #[n(17)]
    AllSources(#[n(0)] lambda_model::SourceSide),
}

/// A request that the engine's host answers. CDDL `host-request`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum HostRequest {
    /// Reads the settings. Answer: `HostSettings` with no effects.
    #[n(0)]
    Read,
    /// Sends one MIDI or OSC message of a scene now, to try it ("Send
    /// now" of the scene editor). Answer: `Done`, or `HostRefused` with
    /// why it did not go (no such port or target, a port that is not
    /// open).
    #[n(10)]
    SendNow(#[n(0)] lambda_model::SceneSend),
    /// Changes the settings, all or none. The host checks each value,
    /// saves the settings and applies them. Answer: `HostSettings` with one
    /// effect per change, in order, or `HostRefused` with the reason.
    /// When an effect is [`HostEffect::NewSession`], a new session starts
    /// after the answer.
    #[n(1)]
    Change(#[n(0)] Vec<HostChange>),
    /// Lists the audio devices again. Answer: `Done` after the list. When
    /// the backends changed, every client gets new capabilities first.
    #[n(2)]
    Devices,
    /// Scans the plug-in folders again. Running racks keep playing. Answer:
    /// `Done` when the scan ended; then the catalogue is the new one.
    /// `Failed(Unsupported)` on a host that does not run plug-ins.
    #[n(3)]
    ScanPlugins,
    /// Starts a new session, as the restart on the engine's machine does.
    /// Answer: `Done`, then a new hello.
    #[n(4)]
    Restart,
    /// Measures the cost table of the current rate, block and worker pool
    /// again, as the engine's first start on a clock does: the session
    /// ends, the host measures and replaces the stored table, and a new
    /// session admits the show against it. Audio stops for some seconds.
    /// Answer: `Done`, then a new hello. `HostRefused` with the reason on
    /// a follower of a protected pair, on a host that does not measure,
    /// and while no clock runs.
    #[n(11)]
    MeasureCosts,
    /// A request to the host's Windows plug-in VM. Answer: `Done` once the
    /// host sent it to the VM; the host report shows the result.
    /// `Failed(NoVm)` on a host without a VM, `Failed(VmControl)` if the
    /// host could not reach the VM's control files.
    #[n(5)]
    Vm(#[n(0)] VmRequest),
    /// A request about the screen of the host's Windows plug-in VM:
    /// installers, licence managers and the windows of VM plug-ins show
    /// there. `Failed(NoVm)` on a host without a VM.
    #[n(6)]
    VmScreen(#[n(0)] ScreenRequest),
    /// Sends the next chunk of a file to run in the host's Windows plug-in
    /// VM: the installer of a plug-in or of a licence manager. Chunks come
    /// in order, from offset 0, as for a show upload; offset 0 starts a new
    /// file. After the last chunk the host copies the file to the guest and
    /// runs it in the guest user's session, so its windows show on the VM
    /// screen ([`HostRequest::VmScreen`]). The VM racks play their fallback
    /// from then until the program ends (`VmReport::installing`); then the
    /// host scans the VM's plug-ins again.
    ///
    /// Answer: `Done` for each chunk. `Failed(NoVm)` on a host without a
    /// VM. `Failed(ChunkOrder)` for a chunk out of order, a name that is not
    /// a plain file name, or a file above [`MAX_INSTALLER_BYTES`].
    /// `Failed(VmControl)` if the VM is not ready or another file is on its
    /// way. `Failed(Storage)` if the host could not keep the file.
    #[n(7)]
    VmInstall {
        /// The file name, without a folder, at most 128 bytes. An `.msi`
        /// runs through the Windows installer.
        #[n(0)]
        name: String,
        /// The next part of the file.
        #[n(1)]
        chunk: Chunk,
    },
    /// A request to the host's recorder or player. Answer: `Done`, or
    /// `HostRefused` with the reason; every client gets the new
    /// [`crate::RecorderState`]. `Failed(Unsupported)` on a host without
    /// a recorder.
    #[n(8)]
    Recorder(#[n(0)] crate::RecorderRequest),
    /// Sets the gain compensation offset of an engine input back to 0
    /// over 10 ms: the preamp's gain now is the new reference. Answer:
    /// `Done`, also when the input had no offset.
    #[n(25)]
    ClearCompensation(#[n(0)] lambda_model::IoChannel),
    /// Clears the stored costs of one plug-in class (by VST3 class ID: every
    /// version, platform, block size and rate), or of every plug-in, the
    /// imported and the learned ones. Answer: `Done`; when an imported cost
    /// went, a new session starts after the answer, so admission no longer
    /// counts it. `Failed(Unsupported)` on a host that does not run
    /// plug-ins.
    #[n(65)]
    ClearPluginCosts(#[n(0)] Option<String>),
    /// Starts a stopped preamp driver again, by package name, with a fresh
    /// count of starts. Answer: `Done`; `HostRefused` for a driver that is
    /// not installed or not on; `Failed(Unsupported)` on a host that runs
    /// no drivers.
    #[n(75)]
    StartDriver(#[n(0)] String),
    /// Clears the show recovery of the host report
    /// ([`crate::HostReport::recovery`]) for every client: an operator
    /// read it. Answer: `Done`.
    #[n(80)]
    DismissRecovery,
    /// A request about the paired clients: the list, a pairing code for a
    /// new client, or a change of a client's access. The engine's server
    /// answers it; a host without a server answers `Failed(Unsupported)`.
    #[n(9)]
    Clients(#[n(0)] crate::ClientsRequest),
}

/// The largest file that [`HostRequest::VmInstall`] takes (2 GiB).
pub const MAX_INSTALLER_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// A request about the screen of the Windows plug-in VM. It works as the
/// streamed editor of a plug-in ([`crate::PluginRequest`]): pictures on
/// request, and input from the one client that holds the screen. CDDL
/// `screen-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ScreenRequest {
    /// Takes the screen: from now on only this client may send input,
    /// until another client takes it. The answer is `Done`.
    #[n(0)]
    Open,
    /// Asks for the next picture of the screen. The answer is
    /// [`crate::Response::Picture`] without an `fx`, when the screen
    /// changed since the client's last picture, at most 30 times a second:
    /// the host holds the request until then, also while the VM is away.
    /// The first picture, and the answer to `full`, cover the whole screen.
    /// A client has one screen picture request at a time: a new one answers
    /// the one that waits with `Done`.
    #[n(1)]
    Picture {
        /// True to get every pixel again.
        #[n(0)]
        full: bool,
    },
    /// Ends the client's pictures of the screen: a picture request that
    /// waits answers `Done`. The answer is `Done`.
    #[n(2)]
    StopPicture,
    /// Input for the guest, from the client that holds the screen. The
    /// answer is `Done`, or `Failed(NotInControl)` from another client.
    /// Positions are pixels of the screen.
    #[n(3)]
    Input(#[n(0)] EditorInput),
}

/// A request to the Windows plug-in VM. CDDL `vm-request`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum VmRequest {
    /// Restarts the VM: QMP quit while it runs, else a start that clears
    /// the start limit. Every VM rack plays its fallback until the VM is
    /// ready again. It also frees dead ports and applies an update.
    #[n(0)]
    Restart,
    /// Restarts the VM with a new C: drive from the installed image. The
    /// plug-ins and licences on C: are lost; licences on the key stay. A
    /// client must ask the operator to confirm it.
    #[n(1)]
    Reset,
}

/// One change of the host settings. CDDL `host-change`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum HostChange {
    /// The block size, in frames, to ask a local device for: 1 to 1024.
    /// A JACK server keeps its own.
    #[n(0)]
    Block(#[n(0)] u16),
    /// The MIDI inputs to open, by port name.
    #[n(1)]
    MidiInputs(#[n(0)] Vec<String>),
    /// The Tunnel interfaces of paths A and B, each `IPv4[/PREFIX]`: none
    /// (Tunnel off), one or two.
    #[n(2)]
    TunnelInterfaces(#[n(0)] Vec<String>),
    /// The AES67 interface, `IPv4[/PREFIX]`, or none.
    #[n(3)]
    Aes67Interface(#[n(0)] Option<String>),
    /// The PTP priority1 (0 to 254) with which the host may be the AES67
    /// grandmaster, or none: it only follows.
    #[n(4)]
    Aes67Master(#[n(0)] Option<u8>),
    /// The DSP pool size, with the lead.
    #[n(5)]
    Workers(#[n(0)] std::num::NonZeroU16),
    /// The admission budget, in percent of a block period: 1 to 100.
    #[n(6)]
    Budget(#[n(0)] u8),
    /// The engine name that clients see.
    #[n(7)]
    Name(#[n(0)] String),
    /// The MIDI outputs to send feedback to, by port name.
    #[n(8)]
    MidiOutputs(#[n(0)] Vec<String>),
    /// The extra local devices that the clock device runs with, by UID, in
    /// channel order: the complete new list (Core Audio only). A UID that
    /// is already stored keeps its stored name and channel counts.
    #[n(9)]
    Devices(#[n(0)] Vec<String>),
    /// The rack time floor of one row of the plug-in qualification table:
    /// a rack is refused when it has less time than this in a block. A
    /// block size that the default table does not have adds a row. Floor
    /// 1 to 100 000 µs; block 1 to 256 frames.
    #[n(10)]
    RackFloor {
        /// The platform of the row.
        #[n(0)]
        platform: RackPlatform,
        /// The block size, in frames.
        #[n(1)]
        block: u16,
        /// The floor, in microseconds.
        #[n(2)]
        floor_us: u32,
    },
    /// Removes every changed row: the default table is in use again.
    #[n(11)]
    ResetRackFloors,
    /// The most plug-in worker processes for one show: 1 to 64.
    #[n(12)]
    PluginWorkers(#[n(0)] u16),
    /// The preamp targets that this engine owns: the complete new list,
    /// each target once. An engine of a protected pair pushes only while
    /// it is in control.
    #[n(13)]
    PreampOwner(#[n(0)] Vec<lambda_model::PreampTarget>),
    /// The Mackie Control surface, or none: its units and what Rec does.
    /// One main unit, at most `MAX_EXTENDERS` extenders, each port once,
    /// and no port of the MIDI map.
    #[n(14)]
    Surface(#[n(0)] Option<crate::SurfaceSettings>),
    /// Turns a preamp driver package on or off, by name. On holds for the
    /// package as it is now: the host takes its hash, and a changed package
    /// is off again.
    #[n(23)]
    DriverOn {
        /// The package name.
        #[n(0)]
        name: String,
        /// True to turn it on.
        #[n(1)]
        on: bool,
    },
    /// Sets one text setting of a preamp driver package. A running driver
    /// starts again with it.
    #[n(24)]
    DriverSetting {
        /// The package name.
        #[n(0)]
        name: String,
        /// The key, as in the manifest.
        #[n(1)]
        key: String,
        /// The text.
        #[n(2)]
        value: String,
    },
}

/// The platform of a row of the plug-in qualification table: one worker
/// build, or racks with segments of both. CDDL `rack-platform`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum RackPlatform {
    /// Native VST3 workers.
    #[n(0)]
    Native,
    /// Windows VST3 workers under Wine.
    #[n(1)]
    Windows,
    /// Racks with native and Windows segments.
    #[n(2)]
    Mixed,
    /// Windows VST3 workers in the Windows plug-in VM: one segment on one
    /// VM port.
    #[n(3)]
    WindowsVm,
}

impl HostChange {
    /// When this change takes effect while the show runs on `clock`.
    #[must_use]
    pub const fn effect(&self, clock: &ClockSource) -> HostEffect {
        match (self, clock) {
            (Self::Block(_) | Self::Devices(_), ClockSource::Local(_))
            | (Self::TunnelInterfaces(_), ClockSource::Tunnel)
            | (Self::Aes67Interface(_) | Self::Aes67Master(_), ClockSource::Aes67 { .. })
            | (
                Self::Workers(_)
                | Self::Budget(_)
                | Self::RackFloor { .. }
                | Self::ResetRackFloors
                | Self::PluginWorkers(_),
                _,
            ) => HostEffect::NewSession,
            (Self::Name(_), _) => HostEffect::NextStart,
            _ => HostEffect::Now,
        }
    }
}

/// When a settings change takes effect. CDDL `host-effect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum HostEffect {
    /// At once, with no new session. A setting for a clock that does not
    /// run now applies when it opens.
    #[n(0)]
    Now,
    /// The host starts a new session for it. Audio stops for a moment.
    #[n(1)]
    NewSession,
    /// When the engine program starts again (the engine name in DNS-SD and
    /// Tunnel).
    #[n(2)]
    NextStart,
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
