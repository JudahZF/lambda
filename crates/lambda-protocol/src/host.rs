//! The host report: the state of the host around an engine, for clients.

use std::num::NonZeroU16;

use minicbor::{Decode, Encode};

use crate::aes67::Aes67Report;
use crate::plugin::{CostKind, RackReport};
use crate::preamp::{CompensationReport, DriverReport, DriverSettings, PreampReport};
use crate::response::Reason;
use lambda_model::{PluginPlatform, PreampTarget, RendererId};

/// What the host of an engine runs: its clock, why the engine is down, why
/// the show does not run, its MIDI and OSC inputs, its AES67 state, its
/// plug-in racks, the redundancy role, the Windows plug-in VM, the preamps
/// and the object renderers. The host sends it
/// after each engine hello and whenever it changes, also while the engine
/// is down. CDDL `host-report`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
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
    /// Key 3: the MIDI ports, inputs and outputs. A failed port of either
    /// kind fails it.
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
    /// Key 8: why connected extra devices are silent in this session: Core
    /// Audio did not join them to the clock device. Absent: every connected
    /// extra device runs, or there is none.
    #[n(8)]
    pub devices: Option<String>,
    /// Key 9: the Windows plug-in VM. Absent on a host without a VM.
    #[n(9)]
    pub vm: Option<VmReport>,
    /// Key 10: the preamp targets that the host's backends know, with
    /// their true state. Absent: none.
    #[cbor(n(10), default, skip_if = "Vec::is_empty")]
    pub preamps: Vec<PreampReport>,
    /// Key 11: the state of each unit of the Mackie Control surface, left
    /// to right. Absent: the settings name no surface.
    #[cbor(n(11), default, skip_if = "Vec::is_empty")]
    pub surface: Vec<SurfaceState>,
    /// Key 12: why plug-ins do not run on this host, in words with the
    /// remedy (the helper programs are missing). Absent: they run, or the
    /// host runs no plug-ins.
    #[n(12)]
    pub plugins: Option<String>,
    /// Key 30: the gain compensation of the engine inputs. Absent: no
    /// input has an offset and no compensation came late.
    #[n(30)]
    pub compensation: Option<CompensationReport>,
    /// Key 51: what the host sent to each object renderer of the show, in
    /// show order. Absent: none, or the host sends no positions.
    #[cbor(n(51), default, skip_if = "Vec::is_empty")]
    pub renderers: Vec<RendererReport>,
    /// Key 61: the installed preamp driver packages, by name. Absent:
    /// none.
    #[cbor(n(61), default, skip_if = "Vec::is_empty")]
    pub drivers: Vec<DriverReport>,
    /// Key 80: the stored running show did not load at the host's start,
    /// and what runs in its place. It stays until a client dismisses it
    /// ([`crate::HostRequest::DismissRecovery`]). Absent: none.
    #[n(80)]
    pub recovery: Option<ShowRecovery>,
    /// Key 81: the last ramped recall did not apply all of its end
    /// values. It stays until the next recall, its undo or a show load.
    /// Absent: none.
    #[n(81)]
    pub recall: Option<RecallFault>,
}

/// A ramped scene recall that did not apply some of its end values (the
/// switches and other values that change when the ramp ends): the show
/// changed during the ramp so that they no longer hold (a new range, or a
/// tap change whose new plan the engine does not admit now). The recall
/// applied every other value, and the pointers name the scene. CDDL
/// `recall-fault`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecallFault {
    /// Key 0: the recalled scene. Absent: the undo of a recall.
    #[n(0)]
    pub scene: Option<lambda_model::SceneId>,
    /// Key 1: the values that did not change, as the scene holds them.
    #[n(1)]
    pub sets: Vec<lambda_model::ParamSet>,
    /// Key 2: the scene's MIDI and OSC messages that the host could not
    /// send, each in words (`MIDI to Lights: the port is not open`).
    /// Absent while empty.
    #[cbor(n(2), default, skip_if = "Vec::is_empty")]
    pub unsent: Vec<String>,
}

/// The running show of the last run did not load at the host's start. The
/// host moved each file that did not load aside, never deleted it, and runs
/// the newest autosave generation that loaded, or a new empty show. CDDL
/// `show-recovery`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ShowRecovery {
    /// Key 0: why the running show did not load.
    #[n(0)]
    pub reason: String,
    /// Key 1: where each file that did not load is now, the running show
    /// first. Empty: the host could not move it.
    #[n(1)]
    pub moved: Vec<String>,
    /// Key 2: the autosave generation that runs now. Absent: the running
    /// show of the last run, or a new empty show (see `moved`).
    #[n(2)]
    pub generation: Option<u8>,
    /// Key 3: the scenes whose stored values were lost (a body that is
    /// missing or damaged): each recalls nothing until the operator
    /// updates it. Absent: none.
    #[cbor(n(3), default, skip_if = "Vec::is_empty")]
    pub lost_scenes: Vec<lambda_model::SceneId>,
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

/// What the host sent to one object renderer since its socket opened. UDP
/// gives no promise of arrival: sent is not received. CDDL
/// `renderer-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RendererReport {
    /// Key 0: the renderer.
    #[n(0)]
    pub renderer: RendererId,
    /// Key 1: datagrams sent.
    #[n(1)]
    pub sent: u64,
    /// Key 2: send errors.
    #[n(2)]
    pub errors: u64,
    /// Key 3: the last error. Absent: none.
    #[n(3)]
    pub last_error: Option<String>,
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
    /// Key 5: for an engine that took control, the changes of the engine
    /// that was in control that this engine did not apply first: the
    /// other engine was gone, or did not answer in time. Absent: none, or
    /// the engine follows.
    #[n(5)]
    pub lost: Option<u32>,
    /// Key 6: audio of the engine in control that the pair cannot
    /// protect, as the engine in control reports it (an engine that
    /// follows repeats its last report). Absent: none.
    #[cbor(n(6), default, skip_if = "Vec::is_empty")]
    pub limits: Vec<ProtectionLimit>,
}

/// Audio of the engine in control that a takeover would change: the other
/// engine cannot play it. A warning beside readiness, never a not-ready
/// reason: a takeover on a fault must still happen. CDDL
/// `protection-limit`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ProtectionLimit {
    /// The show reads player tracks while the player of the engine in
    /// control holds a file. The other engine's player does not play it.
    #[n(0)]
    Playback {
        /// The first track of the first use, from 1.
        #[n(0)]
        first: u16,
        /// Its last track.
        #[n(1)]
        last: u16,
        /// What it feeds, by name: a channel, a tie line, a cue bus's
        /// external input or talkback.
        #[n(2)]
        feeds: String,
        /// How many other uses read player tracks.
        #[n(3)]
        others: u16,
    },
    /// A recording runs on the engine in control, into this file once it
    /// is open. Its take stops at a takeover.
    #[n(1)]
    Recording(#[n(0)] Option<String>),
}

impl ProtectionLimit {
    /// The limit in words, as Setup, the top bar and the hand-over show
    /// it: "Playback is not protected: Play 1-2 feeds Walk-in".
    pub fn words(&self) -> String {
        match self {
            Self::Playback {
                first,
                last,
                feeds,
                others,
            } => {
                let tracks = if first == last {
                    format!("Play {first}")
                } else {
                    format!("Play {first}-{last}")
                };
                let more = match others {
                    0 => String::new(),
                    n => format!(" (+{n} more)"),
                };
                format!("Playback is not protected: {tracks} feeds {feeds}{more}")
            }
            Self::Recording(file) => format!(
                "Recording is not protected: {} stops at a takeover",
                file.as_deref().unwrap_or("the take")
            ),
        }
    }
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
    /// control, or its audio side has not installed the last change yet
    /// (a plan with a strip fade installs some milliseconds after its
    /// commit).
    #[n(1)]
    Syncing,
    /// The engine did not apply a change of the engine in control, for
    /// this reason. It takes a new snapshot later.
    #[n(2)]
    Diverged(#[n(0)] String),
    /// The two engines do not run the same FX kinds. Plug-ins have their
    /// own reasons, by name.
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
    /// The engine fetches this many plug-in states that the show of the
    /// engine in control names, by hash. A change that names a state
    /// counts only once the state is here.
    #[n(6)]
    States(#[n(0)] u32),
    /// The latencies of an output alignment group differ, in samples. 0
    /// for a group that one engine does not have.
    #[n(16)]
    GroupLatency {
        /// The group, or `None`: the default group.
        #[n(0)]
        group: Option<lambda_model::AlignmentGroupId>,
        /// The group's latency on the engine in control.
        #[n(1)]
        control: u32,
        /// The group's latency on this engine.
        #[n(2)]
        own: u32,
    },
    /// This engine does not have a plug-in that the show uses, by name: its
    /// insert would pass dry audio after a takeover.
    #[n(80)]
    PluginMissing(#[n(0)] String),
    /// Both engines have a plug-in that the show uses, and it passes dry
    /// audio on this engine, by name: its rack starts or recovers, is in
    /// quarantine, its worker failed, or it has no runtime.
    #[n(81)]
    PluginFallback(#[n(0)] String),
    /// This engine runs another version of a plug-in that the show uses.
    #[n(82)]
    PluginVersion {
        /// The plug-in name.
        #[n(0)]
        name: String,
        /// The version on the engine in control.
        #[n(1)]
        control: String,
        /// The version on this engine.
        #[n(2)]
        own: String,
    },
    /// Only this engine has a plug-in that the show uses, by name: the
    /// engine in control passes dry audio there, so a takeover would
    /// change the sound.
    #[n(83)]
    PluginOnlyHere(#[n(0)] String),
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

/// The most extender units of a Mackie Control surface: 32 faders with the
/// main unit.
pub const MAX_EXTENDERS: usize = 3;

/// A Mackie Control (MCU) surface: a motor fader surface such as the
/// Mackie MCU, Behringer X-Touch or iCON in Mackie Control mode, with its
/// extenders. HUI is not supported. CDDL `surface-settings`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct SurfaceSettings {
    /// Key 0: the units from left to right: one main unit and at most
    /// [`MAX_EXTENDERS`] extenders, on either side of it. One bank runs
    /// across them.
    #[n(0)]
    pub units: Vec<SurfaceUnit>,
    /// Key 1: what the Rec buttons do. Absent: off.
    #[cbor(n(1), default)]
    pub rec: RecButton,
}

/// One unit of a Mackie Control surface on its MIDI port pair. CDDL
/// `surface-unit`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct SurfaceUnit {
    /// Key 0: the MIDI input of the unit, by exact port name.
    #[n(0)]
    pub input: String,
    /// Key 1: the MIDI output to the unit, by exact port name.
    #[n(1)]
    pub output: String,
    /// Key 2: true for an extender (Mackie Control XT: 8 strips, no
    /// master section); false for the main unit.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub extender: bool,
}

/// What the Rec buttons of a surface do. Operators expect record arm, which
/// Lambda does not have, so by default they do nothing. CDDL `rec-button`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum RecButton {
    /// Nothing; the lamp stays off.
    #[default]
    #[n(0)]
    Off,
    /// A press switches a channel that has a source B patch between source
    /// A and B; its lamp is lit on B. A channel without a B patch does
    /// nothing.
    #[n(1)]
    Source,
}

/// The state of one unit of the Mackie Control surface. CDDL
/// `surface-state`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum SurfaceState {
    /// Both ports are open and the surface answers.
    #[n(0)]
    Connected,
    /// Both ports are open, and the surface sent nothing since they
    /// opened, or stopped answering the host's device query. It is off, or
    /// not in Mackie Control mode.
    #[n(1)]
    NoAnswer,
    /// This port is missing or not unique. The host tries it again.
    #[n(2)]
    PortLost(#[n(0)] String),
}

/// The state of the MIDI ports or the OSC listener. CDDL `input-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum InputReport {
    /// Off: no MIDI port is set, or the show has OSC off.
    #[n(0)]
    Off,
    /// The input runs.
    #[n(1)]
    Running,
    /// The input failed, for this reason. A missing MIDI port is retried.
    #[n(2)]
    Failed(#[n(0)] String),
}

/// The host settings that a client can change, and what the host knows of
/// the choices. The answer to `HostRequest::Read` and
/// `HostRequest::Change`. CDDL `host-settings`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct HostSettings {
    /// Key 0: the engine name that clients see.
    #[n(0)]
    pub name: String,
    /// Key 1: the block size that the host asks a local device for, in
    /// frames.
    #[n(1)]
    pub block: u16,
    /// Key 2: the block sizes, smallest and largest, that the show's local
    /// device reports. Absent when it reports none, or the clock is not a
    /// local device.
    #[n(2)]
    pub blocks: Option<(u16, u16)>,
    /// Key 3: the MIDI inputs to open, by port name.
    #[n(3)]
    pub midi_inputs: Vec<String>,
    /// Key 4: the MIDI inputs that exist now. Absent when the host cannot
    /// list them.
    #[n(4)]
    pub midi_available: Option<Vec<String>>,
    /// Key 5: the Tunnel interfaces of paths A and B, `IPv4/PREFIX`. Empty:
    /// Tunnel is off.
    #[n(5)]
    pub tunnel_interfaces: Vec<String>,
    /// Key 6: the AES67 interface, `IPv4/PREFIX`.
    #[n(6)]
    pub aes67_interface: Option<String>,
    /// Key 7: the PTP priority1 with which the host may be the AES67
    /// grandmaster. Absent: it only follows.
    #[n(7)]
    pub aes67_master: Option<u8>,
    /// Key 8: the DSP pool size, with the lead. Absent: the machine
    /// default.
    #[n(8)]
    pub workers: Option<NonZeroU16>,
    /// Key 9: the admission budget in percent. Absent: 70.
    #[n(9)]
    pub budget: Option<u8>,
    /// Key 10: the MIDI outputs to send feedback to, by port name. Absent:
    /// none.
    #[cbor(n(10), default, skip_if = "Vec::is_empty")]
    pub midi_outputs: Vec<String>,
    /// Key 11: the MIDI outputs that exist now. Absent when the host
    /// cannot list them.
    #[n(11)]
    pub midi_outputs_available: Option<Vec<String>>,
    /// Key 12: the extra local devices that the clock device runs with, in
    /// channel order. Absent: none.
    #[cbor(n(12), default, skip_if = "Vec::is_empty")]
    pub devices: Vec<ExtraDevice>,
    /// Key 13: the plug-in rack limits. Absent: the host runs no plug-ins.
    #[n(13)]
    pub plugins: Option<PluginLimits>,
    /// Key 14: the preamp targets that this engine owns: it pushes the
    /// show's values to them (decision 11). Absent: none, and the host
    /// changes no device.
    #[cbor(n(14), default, skip_if = "Vec::is_empty")]
    pub preamp_owner: Vec<PreampTarget>,
    /// Key 24: the preamp driver packages that are on or have setting
    /// values, by name. Absent: none, and no driver runs.
    #[cbor(n(24), default, skip_if = "Vec::is_empty")]
    pub drivers: Vec<DriverSettings>,
    /// Key 15: the Mackie Control surface. Absent: none.
    #[n(15)]
    pub surface: Option<SurfaceSettings>,
}

/// The plug-in rack limits of a host: the qualification table in use and
/// the worker cap. Admission refuses a rack that has less time in a block
/// than the floor of its row. CDDL `plugin-limits`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PluginLimits {
    /// Key 0: the rows of the platforms that the host runs, by platform and
    /// block size.
    #[n(0)]
    pub rows: Vec<RackFloor>,
    /// Key 1: the most plug-in worker processes for one show.
    #[n(1)]
    pub max_workers: u16,
    /// Key 41: the stored plug-in costs, by plug-in. Absent: none.
    #[cbor(n(41), default, skip_if = "Vec::is_empty")]
    pub costs: Vec<StoredCost>,
}

/// One stored plug-in cost: the worker's time for one block of a rack
/// that held only this plug-in, for one build at one block size and rate.
/// CDDL `stored-cost`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct StoredCost {
    /// Key 0: the VST3 class ID.
    #[n(0)]
    pub class_id: String,
    /// Key 1: the plug-in name, as the report or the show had it.
    #[n(1)]
    pub name: String,
    /// Key 2: the plug-in version that ran.
    #[n(2)]
    pub version: String,
    /// Key 3: the worker build.
    #[n(3)]
    pub platform: PluginPlatform,
    /// Key 4: the block size, in frames.
    #[n(4)]
    pub block: u16,
    /// Key 5: the rate, in hertz.
    #[n(5)]
    pub rate: u32,
    /// Key 6: the cost, in nanoseconds (for a learned cost: the lowest of
    /// the last sessions' measurements).
    #[n(6)]
    pub time_ns: u32,
    /// Key 7: where it came from.
    #[n(7)]
    pub kind: CostKind,
    /// Key 8: true when measured in the Windows plug-in VM, not a Linux worker.
    #[cbor(n(8), default, skip_if = "std::ops::Not::not")]
    pub vm: bool,
}

/// One row of the qualification table. CDDL `rack-floor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RackFloor {
    /// Key 0: the platform.
    #[n(0)]
    pub platform: crate::RackPlatform,
    /// Key 1: the block size, in frames.
    #[n(1)]
    pub block: u16,
    /// Key 2: the least rack time in a block, in microseconds.
    #[n(2)]
    pub floor_us: u32,
    /// Key 3: true if the operator changed it; false: the measured default.
    #[n(3)]
    pub changed: bool,
}

/// One extra local device of the host settings. Its channels follow the
/// clock device's channels and the channels of the extra devices before
/// it. The counts are the device's counts when the operator added it, so
/// the channel layout does not move. CDDL `extra-device`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ExtraDevice {
    /// Key 0: the stable device UID.
    #[n(0)]
    pub uid: String,
    /// Key 1: the display name.
    #[n(1)]
    pub name: String,
    /// Key 2: the input channels that it has in the layout.
    #[n(2)]
    pub inputs: u16,
    /// Key 3: the output channels that it has in the layout.
    #[n(3)]
    pub outputs: u16,
    /// Key 4: true if the host lists the device now. A missing device keeps
    /// its channels: its inputs are silent and its outputs go nowhere.
    #[n(4)]
    pub present: bool,
}
