//! Plug-in messages: the catalogue, parameter lists, state, the plug-in
//! editor, the live state of a running plug-in, and the rack report.

use lambda_model::{FxId, ModelError, PluginParamId, StateHash};
use minicbor::{Decode, Encode};

use crate::editor::EditorInput;
use crate::request::Chunk;
use crate::response::Reason;

/// A request about plug-ins. CDDL `plugin-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum PluginRequest {
    /// Lists the plug-ins that the engine can load. The answer is
    /// [`crate::Response::Plugins`]. Empty on an engine that does not run
    /// plug-ins.
    #[n(0)]
    Catalog,
    /// The parameter list of the plug-in of a [`lambda_model::FxKind::Plugin`]
    /// instance. The answer is [`crate::Response::PluginParams`].
    #[n(1)]
    Params(#[n(0)] FxId),
    /// Saves the current state of a plug-in instance into the show. The
    /// engine commits it as [`lambda_model::Edit::SetPluginState`] when it
    /// changed. The answer is [`crate::Response::PluginState`]: the state
    /// by reference.
    #[n(2)]
    State(#[n(0)] FxId),
    /// Opens the plug-in's own window (its editor), or brings it to the
    /// front when it is open: on the engine's screen, or for the clients
    /// when the engine streams editors ([`crate::EditorMode`]). On a
    /// streamed editor, the client that opens it holds it: only that
    /// client may send input, until another client opens it. The answer
    /// is [`crate::Response::Done`] when the engine sent the request to
    /// the plug-in, else `Failed(Unsupported)`: the engine cannot show
    /// editors ([`crate::Capabilities::plugin_editors`]), the plug-in has
    /// none, or it does not run. [`PluginLive::editor`] gives the result.
    #[n(3)]
    OpenEditor(#[n(0)] FxId),
    /// Closes the plug-in's window, for every client. The answer is as for
    /// [`PluginRequest::OpenEditor`].
    #[n(4)]
    CloseEditor(#[n(0)] FxId),
    /// Asks for the next picture of the plug-in's window, when the engine
    /// streams editors. The answer is [`crate::Response::Picture`] when the
    /// window changed since the client's last picture, at most 30 times a
    /// second: the engine holds the request until then, also while the
    /// window is not open. The first picture, and the answer to `full`,
    /// cover the whole window. A client has one picture request at a time:
    /// a new one answers the one that waits with `Done`. Else
    /// `Failed(Unsupported)`.
    #[n(5)]
    Picture {
        /// The plug-in instance.
        #[n(0)]
        fx: FxId,
        /// True to get every pixel again.
        #[n(1)]
        full: bool,
    },
    /// Ends the client's pictures: a picture request that waits answers
    /// `Done`. The answer is `Done`. The window stays open.
    #[n(6)]
    StopPicture,
    /// Input for the plug-in's window, from the client that holds it
    /// ([`PluginRequest::OpenEditor`]). The answer is `Done`, or
    /// `Failed(NotInControl)` from another client, or `Failed(Unsupported)`
    /// when the engine does not stream editors.
    #[n(7)]
    Input(#[n(0)] FxId, #[n(1)] EditorInput),
    /// Sends the next chunk of a plug-in state to the engine, before an
    /// edit names it. Chunks come in order from offset 0; offset 0 starts
    /// a new upload. The answer is `Done`, and after the last chunk
    /// [`crate::Response::PluginState`] with the state's reference, which
    /// an edit or a preset save then names. The engine keeps a state that
    /// no show names among its recent states (architecture section 6).
    /// `Failed(ChunkOrder)` for a chunk out of order or a total over
    /// [`lambda_model::MAX_PLUGIN_STATE_BYTES`].
    #[n(8)]
    PutState(#[n(0)] Chunk),
    /// Asks for the chunk of a plug-in state that starts at `offset`, by
    /// hash. The answer is [`crate::Response::StateChunk`], or
    /// `Failed(StateNotFound)` when the engine does not have the state.
    #[n(9)]
    GetState {
        /// The state.
        #[n(0)]
        state: StateHash,
        /// The byte offset.
        #[n(1)]
        offset: u64,
    },
}

/// One parameter of a plug-in, as the plug-in declares it. Values on the
/// wire are normalized, 0 to 1. CDDL `plugin-param`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one VST3 parameter flag"
)]
pub struct PluginParam {
    /// Key 0: the VST3 parameter ID.
    #[n(0)]
    pub id: PluginParamId,
    /// Key 1: the name.
    #[n(1)]
    pub name: String,
    /// Key 2: the unit label, for example `dB`. May be empty.
    #[n(2)]
    pub unit: String,
    /// Key 3: the default, normalized.
    #[cbor(n(3), with = "lambda_model::cbor::float")]
    pub default: f32,
    /// Key 4: the number of steps; 0 for a continuous parameter.
    #[n(4)]
    pub steps: u32,
    /// Key 5: true if only the plug-in changes it.
    #[n(5)]
    pub read_only: bool,
    /// Key 6: true if the plug-in hides it from a generic page.
    #[n(6)]
    pub hidden: bool,
    /// Key 7: true if its steps are a list of named choices.
    #[n(7)]
    pub list: bool,
    /// Key 8: true if it is the plug-in's own bypass.
    #[n(8)]
    pub bypass: bool,
}

/// The plug-in's window. CDDL `editor-state`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum EditorState {
    /// The plug-in has no editor, or the engine cannot show it.
    #[n(0)]
    None,
    /// The window is closed.
    #[n(1)]
    Closed,
    /// The engine asked the plug-in to open the window.
    #[n(2)]
    Opening,
    /// The window is open.
    #[n(3)]
    Open,
    /// The last open failed, for this reason. The window is closed.
    #[n(4)]
    Failed(#[n(0)] String),
    /// The window is open on the engine's screen, not in the stream: the
    /// stream cannot picture this editor (macOS: an editor that draws with
    /// OpenGL or Metal).
    #[n(5)]
    OnScreen,
}

/// The plug-in's own display text of one parameter value. CDDL
/// `param-text`: `[id, value, text]`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct ParamText {
    /// The VST3 parameter ID.
    #[n(0)]
    pub id: PluginParamId,
    /// The value that the text shows, normalized.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub value: f32,
    /// The text, without the unit, for example `3.5` or `On`.
    #[n(2)]
    pub text: String,
}

/// The live state of a running plug-in instance, in the detail meters of
/// a client that subscribes to it ([`crate::FxMeters::plugin`]). CDDL
/// `plugin-live`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PluginLive {
    /// Key 0: the plug-in's window.
    #[n(0)]
    pub editor: EditorState,
    /// Key 1: the display texts that changed since the client's last frame;
    /// all of them in the first frame after the subscription. The engine
    /// reads a text after the value changes, so it can lag the value.
    #[cbor(n(1), default, skip_if = "Vec::is_empty")]
    pub texts: Vec<ParamText>,
    /// Key 2: true once the parameter list ([`PluginRequest::Params`])
    /// comes from the running plug-in, with its flags; false while it
    /// comes from the catalogue. A client asks for the list again when it
    /// turns true.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub params: bool,
    /// Key 3: the parameter that the operator changed last in the plug-in's
    /// window, if any (the newest window edit).
    #[n(3)]
    pub touched: Option<PluginParamId>,
    /// Key 4: why the engine did not keep the last state that the plug-in
    /// saved by itself (at a window close) or on a client's request. The
    /// show keeps its earlier state. Absent after the next state that the
    /// engine keeps.
    #[n(4)]
    pub refused: Option<StateRefusal>,
    /// Key 5: the parameters whose value the engine could not read from the
    /// running plug-in after its retries. The show does not know them, so a
    /// scene does not store them. Absent while none.
    #[cbor(n(5), default, skip_if = "Vec::is_empty")]
    pub unread: Vec<PluginParamId>,
}

/// Why the engine refused a plug-in state. CDDL `state-refusal`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum StateRefusal {
    /// The state breaks a model rule, for example its size.
    #[n(0)]
    Invalid(#[n(0)] ModelError),
    /// The state does not fit the engine, for these reasons.
    #[n(1)]
    Rejected(#[n(0)] Vec<Reason>),
}

/// Why a rack plays its fallback. CDDL `rack-fault`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum RackFault {
    /// The rack output was not ready at its read: a miss. The rack waits
    /// for a new worker.
    #[n(0)]
    Miss,
    /// The worker failed or exited. The rack waits for a new worker.
    #[n(1)]
    Worker,
    /// The plug-ins report more latency than the rack's reserve. The rack
    /// returns when the reserve covers it (a larger reserve recompiles the
    /// rack) or the latency falls.
    #[n(2)]
    Latency,
    /// The workers did not switch the rack's slots (a plug-in disabled or
    /// enabled) within the switch wait, or the host cannot switch them now
    /// (a plug-in scan runs, or the rack's supervision stopped). The rack
    /// returns when the workers run the show's slots.
    #[n(42)]
    Switch,
}

/// The state of one rack. CDDL `rack-state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum RackState {
    /// The rack waits for its first worker. It plays the fallback.
    #[n(0)]
    Starting,
    /// The rack plays the plug-ins.
    #[n(1)]
    Running,
    /// The worker is back. The rack plays the fallback until three valid
    /// blocks have come.
    #[n(2)]
    Recovering,
    /// The rack plays the fallback, for this reason.
    #[n(3)]
    Fallback(#[n(0)] RackFault),
}

/// Why a rack has no runtime. The rack plays its fallback; this is never
/// an admission refusal. CDDL `no-runtime`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum NoRuntime {
    /// A plug-in of the rack is not in a catalogue of the host.
    #[n(0)]
    NotInstalled,
    /// The rack's VM port is dead, and no free port is left. An operator
    /// VM restart brings it back.
    #[n(1)]
    DeadPort,
    /// The VM must restart to apply an update.
    #[n(2)]
    VmUpdate,
    /// The host did not promote the rack: the show would break a limit.
    #[n(3)]
    NotAdmitted,
}

/// Where a rack runs. The host chooses it for each rack. CDDL
/// `rack-runtime`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum RuntimeKind {
    /// On the engine's machine: the host's own worker processes (native,
    /// and on Linux also Wine). The name is older than the macOS host.
    #[n(0)]
    Linux,
    /// In the Windows plug-in VM: one guest worker process.
    #[n(1)]
    Vm,
    /// Nowhere, for this reason. The rack plays its fallback.
    #[n(2)]
    None(#[n(0)] NoRuntime),
}

/// One rack: a contiguous run of plug-in inserts on one strip. CDDL
/// `rack-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RackReport {
    /// Key 0: the plug-in instances of the rack, in signal order.
    #[n(0)]
    pub fx: Vec<FxId>,
    /// Key 1: the state.
    #[n(1)]
    pub state: RackState,
    /// Key 2: missed reads since the rack started.
    #[n(2)]
    pub misses: u64,
    /// Key 3: worker faults since the rack started.
    #[n(3)]
    pub faults: u64,
    /// Key 4: times the rack went to its fallback after it played the
    /// plug-ins.
    #[n(4)]
    pub fallbacks: u64,
    /// Key 5: new workers after a miss or a fault.
    #[n(5)]
    pub replacements: u64,
    /// Key 6: the latency that the plug-ins report, in frames.
    #[n(6)]
    pub latency: u32,
    /// Key 7: where the rack runs.
    #[n(7)]
    pub runtime: RuntimeKind,
    /// Key 8: the worker's time for one block of the whole rack (all its
    /// plug-ins), over the last period of about one second. `None` before
    /// the first period with a block time, and from a worker that gives no
    /// times.
    #[n(8)]
    pub time: Option<RackTime>,
    /// Key 9: the plug-ins of the rack with no measured cost, in signal
    /// order. Admission does not count their CPU time.
    #[cbor(n(9), default, skip_if = "Vec::is_empty")]
    pub unmeasured: Vec<FxId>,
    /// Key 10: the rack's worker window, in nanoseconds: one block period
    /// less the schedule bound up to the end of the rack's layer. 0 from an
    /// engine that does not send it.
    #[cbor(n(10), default)]
    pub window_ns: u32,
    /// Key 49: the stored costs of the rack's enabled plug-ins that have
    /// one, in signal order. The host fills it; empty from the engine.
    #[cbor(n(49), default, skip_if = "Vec::is_empty")]
    pub costs: Vec<PluginCostLine>,
    /// Key 50: the rack time that the rack needs with every stored cost,
    /// the learned ones included (the larger of the two of a plug-in):
    /// (segments − 1) × hop margin + floor + Σ cost × 1.25, in
    /// nanoseconds. Above the window, a learned cost warns: the rack may
    /// miss. 0: no stored cost, or an engine or host that does not send it.
    #[cbor(n(50), default, skip_if = "is_zero")]
    pub need_ns: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "minicbor's skip_if")]
fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Where a stored plug-in cost came from (architecture 8.9, "Plug-in
/// costs"). CDDL `cost-kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum CostKind {
    /// Imported from a `plugins check` report of this machine. Admission
    /// counts it and can refuse a show with it.
    #[n(0)]
    Imported,
    /// Imported from a report of another machine, because the operator
    /// forced it. Admission counts it as an imported cost.
    #[n(1)]
    Foreign,
    /// Learned by the engine from a running rack. Advisory: admission
    /// never refuses a show with it; the host warns instead.
    #[n(2)]
    Learned,
}

/// The stored costs of one enabled plug-in of a running rack, at the
/// plan's block size and rate. CDDL `plugin-cost-line`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PluginCostLine {
    /// Key 0: the plug-in instance.
    #[n(0)]
    pub fx: FxId,
    /// Key 1: the imported cost, in nanoseconds. Admission counts it.
    #[n(1)]
    pub imported_ns: Option<u32>,
    /// Key 2: true if the imported cost is from another machine.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub foreign: bool,
    /// Key 3: the cost that the engine learned, in nanoseconds: the lowest
    /// of the last sessions' measurements. Advisory only.
    #[n(3)]
    pub learned_ns: Option<u32>,
}

/// The worker's time for the blocks of one rack in one period, from its
/// claim of the request to its completion. CDDL `rack-time`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct RackTime {
    /// Key 0: the 99th percentile, in nanoseconds (2 µs resolution).
    #[n(0)]
    pub p99_ns: u32,
    /// Key 1: the largest time, in nanoseconds.
    #[n(1)]
    pub max_ns: u32,
}
