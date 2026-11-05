//! Protected Tunnel flows (Tunnel spec 03 section 9): the three hooks of
//! the redundancy role (architecture section 8.8) and their Tunnel
//! adapter.
//!
//! - [`CycleWithhold`]: the audio app marks a cycle as not rendered
//!   (Tunnel AB-25). The device then sends no packet of a protected flow
//!   for that cycle, so receivers do not play valid silence.
//!   [`Withhold`] calls `Block::withhold`.
//! - [`SwitchEvents`]: the device accepted a `ProtectSwitch` for a group and
//!   a side (Tunnel AB-32). [`TunnelSwitches`] reads them from
//!   `Device::take_protect_switches`.
//! - [`ProtectSelect`]: the engine asks the master to switch a group to a
//!   side (Tunnel ROUTE-92), for an operator's hand-over. [`ClientSelect`]
//!   sends it through a Tunnel control client.
//!
//! A standalone engine never withholds ([`withhold`]). The device of a
//! main or backup engine declares protected send and is not master-capable
//! (`DeviceConfig::protected_sender`, Tunnel PROF-59).

use std::num::NonZeroU16;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};

use tunnel_device::Client;
use tunnel_host::audio::Block;
use tunnel_types::GroupId;

use super::TunnelIo;
use crate::redundancy::Role;

/// The side of a protected group (Tunnel `protect-role`). The protocol
/// type, so the host report carries it as it is.
pub use lambda_protocol::ProtectSide as Side;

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

/// Asks the Tunnel master to switch a protected group (Tunnel ROUTE-92).
pub trait ProtectSelect: Send {
    /// Control thread. Sends `ProtectSelect(group, side)` to the master. It
    /// must not wait for the master's reply: the switch comes back as a
    /// `ProtectSwitch` through [`SwitchEvents`].
    ///
    /// # Errors
    ///
    /// The command could not be sent, for example while no master is
    /// known.
    fn select(&mut self, group: NonZeroU16, side: Side) -> Result<(), SelectError>;
}

/// [`ProtectSelect::select`] could not send the command to the master.
#[derive(Debug, thiserror::Error)]
#[error("the command could not be sent to the Tunnel master")]
pub struct SelectError;

/// The withhold of a standalone engine: it marks nothing.
#[derive(Debug, Default)]
pub struct NoWithhold;

impl CycleWithhold for NoWithhold {
    fn withhold(&mut self, _block: &mut Block<'_>) {}
}

/// The withhold of a main or backup engine: `Block::withhold` (Tunnel
/// AB-25). It sets a flag in the block, so it is real-time.
#[derive(Debug, Default)]
pub struct Withhold;

impl CycleWithhold for Withhold {
    fn withhold(&mut self, block: &mut Block<'_>) {
        block.withhold();
    }
}

/// The withhold for the app of an engine with `role`. A standalone engine
/// never withholds.
pub(crate) fn withhold(role: &Role) -> Box<dyn CycleWithhold> {
    match role {
        Role::Standalone => Box::new(NoWithhold),
        Role::Protected { .. } => Box::new(Withhold),
    }
}

/// A switch source that never has a command.
#[derive(Debug, Default)]
pub struct NoSwitches;

impl SwitchEvents for NoSwitches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        None
    }
}

/// The `ProtectSwitch` commands that a Tunnel device accepted, from
/// `Device::take_protect_switches`. The device sends them for the groups
/// whose main or backup endpoint it hosts; it never waits on them.
#[derive(Debug)]
pub struct TunnelSwitches(pub Receiver<tunnel_device::ProtectSwitch>);

impl SwitchEvents for TunnelSwitches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        let switch = self.0.try_recv().ok()?;
        Some(ProtectSwitch {
            group: switch.group.0,
            side: match switch.side {
                tunnel_types::Side::Main => Side::Main,
                tunnel_types::Side::Backup => Side::Backup,
            },
        })
    }
}

/// A master link that sends nothing: a device that is not adopted.
#[derive(Debug, Default)]
pub struct NoSelect;

impl ProtectSelect for NoSelect {
    fn select(&mut self, _group: NonZeroU16, _side: Side) -> Result<(), SelectError> {
        Err(SelectError)
    }
}

/// Sends `ProtectSelect` through a Tunnel control client of the system.
/// It does not wait for the master's Ack: the client sends and retries the
/// request on its own thread, and the switch comes back as a
/// `ProtectSwitch`. A master that refuses it (for example, a group that is
/// not set) gives no switch, so the role does not change.
#[derive(Debug)]
pub struct ClientSelect(pub Client);

impl ProtectSelect for ClientSelect {
    fn select(&mut self, group: NonZeroU16, side: Side) -> Result<(), SelectError> {
        let side = match side {
            Side::Main => tunnel_types::Side::Main,
            Side::Backup => tunnel_types::Side::Backup,
        };
        // The request stays in flight when its reply handle drops.
        drop(self.0.protect_select(GroupId(group), side));
        Ok(())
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

/// The master link of the host's Tunnel device, once it runs.
pub(crate) struct DeviceSelect(pub(crate) Arc<Mutex<Option<Arc<Mutex<TunnelIo>>>>>);

impl ProtectSelect for DeviceSelect {
    fn select(&mut self, group: NonZeroU16, side: Side) -> Result<(), SelectError> {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.as_ref()
            .ok_or(SelectError)?
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .select(group, side)
    }
}
