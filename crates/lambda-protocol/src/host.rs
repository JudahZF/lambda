//! The host report: the state of the host around an engine, for clients.

use std::num::NonZeroU16;

use minicbor::{Decode, Encode};

use crate::aes67::Aes67Report;
use crate::plugin::RackReport;
use crate::response::Reason;

/// What the host of an engine runs: its clock, why the engine is down, why
/// the show does not run, its MIDI and OSC inputs, its AES67 state and its
/// plug-in racks and the redundancy role. The host sends it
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
}

/// The role of an engine in a protected group of Tunnel flows, and its
/// state. CDDL `redundancy-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RedundancyReport {
    /// Key 0: the protected group of the main and the backup.
    #[n(0)]
    pub group: NonZeroU16,
    /// Key 1: the role and its state.
    #[n(1)]
    pub state: RedundancyState,
    /// Key 2: why a backup on standby is not ready. Empty: it is ready, or
    /// the engine is not a backup on standby.
    #[n(2)]
    pub not_ready: Vec<NotReady>,
}

/// The role of an engine and its state. Only an engine in control accepts
/// edits. CDDL `redundancy-state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum RedundancyState {
    /// The main engine. It is in control.
    #[n(0)]
    Main,
    /// A main engine that the backup replaced. It sends no protected flows
    /// and accepts no edits until an operator adds it again.
    #[n(1)]
    Retired,
    /// A backup engine that follows its main. It accepts no edits. It
    /// sends its protected flows only while it is ready.
    #[n(2)]
    Standby,
    /// A backup engine after the Tunnel master confirmed the takeover. It
    /// is in control.
    #[n(3)]
    InControl,
}

/// Why a backup engine on standby is not ready. CDDL `not-ready`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum NotReady {
    /// No link to the main engine, for this reason.
    #[n(0)]
    Link(#[n(0)] String),
    /// The backup waits for a snapshot of the main's show.
    #[n(1)]
    Syncing,
    /// The backup did not apply a change of the main, for this reason. It
    /// takes a new snapshot later.
    #[n(2)]
    Diverged(#[n(0)] String),
    /// The two engines do not run the same FX kinds and plug-ins.
    #[n(3)]
    Inventory,
    /// The declared latencies differ, in samples.
    #[n(4)]
    Latency {
        /// The main's declared latency.
        #[n(0)]
        main: u32,
        /// The backup's declared latency.
        #[n(1)]
        backup: u32,
    },
    /// The backup's inputs are not valid: its clock does not run, its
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
