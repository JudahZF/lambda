//! Plug-in messages: the catalogue, parameter lists, state, and the rack
//! report.

use lambda_model::{FxId, PluginParamId};
use minicbor::{Decode, Encode};

/// A request about plug-ins. CDDL `plugin-request`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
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
}

/// One parameter of a plug-in, as the plug-in declares it. Values on the
/// wire are normalized, 0 to 1. CDDL `plugin-param`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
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
