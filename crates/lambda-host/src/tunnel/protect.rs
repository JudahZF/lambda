//! Protected Tunnel flows (Tunnel spec 03 section 9): the two hooks that
//! the Tunnel adapter implements for the redundancy role (architecture
//! section 8.8).
//!
//! - [`CycleWithhold`]: the audio app marks a cycle as not rendered
//!   (Tunnel AB-25). The device then sends no packet of a protected flow
//!   for that cycle, so receivers do not play valid silence.
//! - [`SwitchEvents`]: the device accepted a `ProtectSwitch` for a group and
//!   a side (Tunnel AB-32).
//!
//! The Tunnel library has no app API for either yet. [`hooks`] is the one
//! place to wire it: today it gives no-ops, so a main never withholds and
//! a backup never takes over.

use std::num::NonZeroU16;
use std::sync::{Arc, Mutex, PoisonError};

use tunnel_host::audio::Block;

use super::TunnelIo;
use crate::redundancy::Role;

/// The side of a protected group (Tunnel `protect-role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The main engine.
    Main,
    /// The backup engine.
    Backup,
}

/// A `ProtectSwitch` that the device accepted (Tunnel AB-32): the master
/// moved the receivers of `group` to `side`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectSwitch {
    /// The protected group.
    pub group: NonZeroU16,
    /// The side that the receivers play now.
    pub side: Side,
}

/// Marks Tunnel cycles that the engine did not render (Tunnel AB-25).
///
/// The audio app calls [`CycleWithhold::withhold`] from
/// `AudioApp::process` on the network thread, at most once per cycle,
/// for the cycle of `block`. Real-time: an implementation must not
/// allocate, lock or wait.
pub trait CycleWithhold: Send {
    /// Marks the cycle of `block` as not rendered.
    fn withhold(&mut self, block: &mut Block<'_>);
}

/// The `ProtectSwitch` commands that the device accepted (Tunnel AB-32), in
/// order. The control thread polls it at every pass.
pub trait SwitchEvents: Send {
    /// The next accepted `ProtectSwitch`, or `None`.
    fn next_switch(&mut self) -> Option<ProtectSwitch>;
}

/// The withhold of a standalone engine, and of a device without the Tunnel
/// API: it marks nothing.
#[derive(Debug, Default)]
pub struct NoWithhold;

impl CycleWithhold for NoWithhold {
    fn withhold(&mut self, _block: &mut Block<'_>) {}
}

/// A switch source that never has a command.
#[derive(Debug, Default)]
pub struct NoSwitches;

impl SwitchEvents for NoSwitches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        None
    }
}

/// The hooks of one Tunnel device.
pub(crate) struct Hooks {
    /// For the audio app.
    pub(crate) withhold: Box<dyn CycleWithhold>,
    /// For the control thread.
    pub(crate) switches: Box<dyn SwitchEvents>,
}

/// The hooks for a device of an engine with `role`. A standalone engine
/// never withholds.
///
/// Wire the Tunnel adapter here when the Tunnel library has the app API:
/// for a main or a backup, a withhold that marks the cycle (AB-25) and a
/// source of the `ProtectSwitch` commands that the device accepted (AB-32).
/// The device must then also declare protected send (capabilities key 13)
/// and master-capable false (Tunnel ROUTE-86).
pub(crate) fn hooks(role: &Role) -> Hooks {
    match role {
        Role::Standalone | Role::Main { .. } | Role::Backup { .. } => Hooks {
            withhold: Box::new(NoWithhold),
            switches: Box::new(NoSwitches),
        },
    }
}

/// The switch commands of the host's Tunnel device, once it runs. The host
/// starts the device with the first Tunnel session.
pub(crate) struct DeviceSwitches(pub(crate) Arc<Mutex<Option<Arc<Mutex<TunnelIo>>>>>);

impl SwitchEvents for DeviceSwitches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.as_ref()?
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_switch()
    }
}
