//! The host report: the state of the host around an engine, for clients.

use std::num::NonZeroU16;

use minicbor::{Decode, Encode};

use crate::aes67::Aes67Report;
use crate::plugin::RackReport;
use crate::response::Reason;

/// What the host of an engine runs: its clock, why the engine is down, why
/// the show does not run, its MIDI and OSC inputs, its AES67 state, its
/// plug-in racks, the redundancy role and the Windows plug-in VM. The host
/// sends it
/// after each engine hello and whenever it changes, also while the engine
/// is down. CDDL `host-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct HostReport {
    /// Key 0: the clock.
    #[n(0)]
    pub clock: ClockReport,
    /// Key 1: why the engine is down. Absent while it runs.
    #[n(1)]
    pub fault: Option<HostFault>,
    /// Key 2: why the show cannot run on this clock; audio is silent.
    /// Empty when the show runs.
    #[n(2)]
    pub unadmitted: Vec<Reason>,
    /// Key 3: the MIDI input.
    #[n(3)]
    pub midi: InputReport,
    /// Key 4: the OSC input.
    #[n(4)]
    pub osc: InputReport,
    /// Key 5: the AES67 state. Absent while the show clock is not AES67.
    #[n(5)]
    pub aes67: Option<Aes67Report>,
    /// Key 6: the plug-in racks of the running plan, in strip order. Empty
    /// without racks.
    #[n(6)]
    pub racks: Vec<RackReport>,
    /// Key 7: the redundancy role and its state. Absent on a standalone
    /// engine.
    #[n(7)]
    pub redundancy: Option<RedundancyReport>,
    /// Key 8: the Windows plug-in VM. Absent on a host without a VM.
    #[n(8)]
    pub vm: Option<VmReport>,
}

/// The Windows plug-in VM of a host. CDDL `vm-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct VmReport {
    /// Key 0: the state.
    #[n(0)]
    pub state: VmState,
    /// Key 1: the configured VM ports, one per real-time vCPU.
    #[n(1)]
    pub ports: u16,
    /// Key 2: the dead ports, in order. The live ports are the configured
    /// ports less these. A VM restart frees them.
    #[n(2)]
    pub dead_ports: Vec<u16>,
    /// Key 3: the VM runs the D: image of another Lambda release. VM racks
    /// have no runtime until a VM restart.
    #[n(3)]
    pub update_needed: bool,
    /// Key 4: an installer runs in the VM. VM racks play their fallback
    /// until it exits.
    #[n(4)]
    pub installing: bool,
}

/// The state of the Windows plug-in VM, as the host sees it. The host
/// cannot ask systemd, so it tells `Off` from `Failed` by time alone. CDDL
/// `vm-state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum VmState {
    /// The VM does not run. systemd starts it again within seconds.
    #[n(0)]
    Off,
    /// The VM runs, and its agent does not answer yet (Windows starts) or
    /// its heartbeat is late. VM racks play their fallback.
    #[n(1)]
    Starting,
    /// The agent answers. VM racks can run.
    #[n(2)]
    Ready,
    /// The VM stayed off: it stopped after the start limit, or it cannot
    /// start. Only a VM restart or reset brings it back.
    #[n(3)]
    Failed,
}

/// The role of an engine in a protected group of Tunnel flows, and its
/// state. CDDL `redundancy-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RedundancyReport {
    /// Key 0: the protected group of the two engines.
    #[n(0)]
    pub group: NonZeroU16,
    /// Key 1: the state.
    #[n(1)]
    pub state: RedundancyState,
    /// Key 2: why this engine, while it follows, is not ready. Empty: it
    /// is ready, or it is in control.
    #[n(2)]
    pub not_ready: Vec<NotReady>,
    /// Key 3: the side of the group that this engine's flows are.
    #[n(3)]
    pub side: ProtectSide,
    /// Key 4: for an engine in control, the other engine's last status:
    /// empty if it is ready, else why not. Absent while the other engine
    /// does not follow this one, and on an engine that follows.
    #[n(4)]
    pub peer: Option<Vec<NotReady>>,
}

/// The side of a Tunnel protected group (Tunnel `protect-role`): which of
/// the group's two source endpoints an engine sends. CDDL `protect-side`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum ProtectSide {
    /// The main endpoint. Receivers play it first.
    #[n(0)]
    Main,
    /// The backup endpoint.
    #[n(1)]
    Backup,
}

impl ProtectSide {
    /// The other side.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Main => Self::Backup,
            Self::Backup => Self::Main,
        }
    }
}

/// The state of an engine in a protected group. Only the engine in
/// control accepts edits. CDDL `redundancy-state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum RedundancyState {
    /// The engine accepts edits. Its flows are the ones that receivers
    /// play, or they return to them by themselves.
    #[n(0)]
    InControl,
    /// The engine follows the engine in control. It accepts no edits. It
    /// sends its protected flows only while it is ready.
    #[n(1)]
    Following,
}

/// Why an engine that follows is not ready. CDDL `not-ready`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum NotReady {
    /// No link to the engine in control, for this reason.
    #[n(0)]
    Link(#[n(0)] String),
    /// The engine waits for a snapshot of the show of the engine in
    /// control.
    #[n(1)]
    Syncing,
    /// The engine did not apply a change of the engine in control, for
    /// this reason. It takes a new snapshot later.
    #[n(2)]
    Diverged(#[n(0)] String),
    /// The two engines do not run the same FX kinds and plug-ins.
    #[n(3)]
    Inventory,
    /// The declared latencies differ, in samples.
    #[n(4)]
    Latency {
        /// The declared latency of the engine in control.
        #[n(0)]
        control: u32,
        /// This engine's declared latency.
        #[n(1)]
        own: u32,
    },
    /// The engine's inputs are not valid: its clock does not run, its
    /// engine is down, or its show is not admitted.
    #[n(5)]
    Inputs,
}

/// The state of the engine's clock. CDDL `clock-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ClockReport {
    /// The clock runs the engine.
    #[n(0)]
    Running,
    /// The clock did not open. The engine runs without audio, clients can
    /// still edit the show, and the host tries the clock again.
    #[n(1)]
    Waiting(#[n(0)] String),
}

/// Why the engine is down. CDDL `host-fault`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum HostFault {
    /// A DSP task failed. The host starts the engine again after
    /// `retry_ms` milliseconds, counted from when it sent the report.
    #[n(0)]
    Dsp {
        /// The delay before the restart, in milliseconds.
        #[n(0)]
        retry_ms: u32,
    },
    /// DSP tasks failed too often. The engine stays down until an operator
    /// restarts it on the engine's machine.
    #[n(1)]
    DspHalted,
    /// The engine did not start, for this reason. The host tries again.
    #[n(2)]
    Start(#[n(0)] String),
}

/// The state of a MIDI or OSC input. CDDL `input-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum InputReport {
    /// Off: no MIDI input is set, or the show has OSC off.
    #[n(0)]
    Off,
    /// The input runs.
    #[n(1)]
    Running,
    /// The input failed, for this reason. A missing MIDI input is retried.
    #[n(2)]
    Failed(#[n(0)] String),
}
