//! Plug-in messages: the catalogue, parameter lists, state, the plug-in
//! editor, the live state of a running plug-in, and the rack report.

use lambda_model::{FxId, PluginParamId};
use minicbor::{Decode, Encode};

use crate::editor::EditorInput;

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
    /// Saves the current state of a plug-in instance into the show and
    /// sends it back. The engine commits it as
    /// [`lambda_model::Edit::SetPluginState`] when it changed. The answer
    /// is [`crate::Response::PluginState`].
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
    /// On Linux: native and Wine worker processes.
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
}
