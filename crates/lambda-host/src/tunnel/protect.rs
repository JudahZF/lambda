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
//!   `Device::take_protect_switches`, and asks the master once a second
//!   for the side of each group, for a switch that the device missed.
//! - [`ProtectSelect`]: the engine asks the master to switch a group to a
//!   side (Tunnel ROUTE-92), for an operator's hand-over. [`ClientSelect`]
//!   sends it through a Tunnel control client.
//!
//! A standalone engine never withholds ([`withhold`]). The device of a
//! main or backup engine declares protected send and is not master-capable
//! (`DeviceConfig::protected_sender`, Tunnel PROF-59).

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};

use tunnel_device::Client;
use tunnel_host::audio::Block;
use tunnel_types::{GroupId, ProtectRecord, QueryKind};

use super::{Query, TunnelIo};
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

    /// Control thread, once a second. An implementation may ask the master
    /// for the side of each group here, so that a switch that the device
    /// missed still comes (see [`TunnelSwitches`]). It must not wait.
    fn check(&mut self) {}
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
/// `Device::take_protect_switches`, and a repair for the ones that it
/// missed.
///
/// The master does not repeat a switch to a sender that it could not reach
/// (for example, while the sender's link is down), and it repairs only
/// receivers from their Status (Tunnel ROUTE-91). So at each
/// [`SwitchEvents::check`] this asks the master for the side that it holds
/// for each group (`Query protection`). A side that differs from the last
/// one seen comes as a switch. A reply is dropped if a switch came while it
/// was on its way, because it can be older. The first reply also tells an
/// engine that restarts which side the receivers play.
pub struct TunnelSwitches {
    switches: Receiver<tunnel_device::ProtectSwitch>,
    /// A control client of the system, once the device is adopted.
    client: Option<Arc<Client>>,
    query: Option<Query<Vec<ProtectRecord>>>,
    /// A switch came while the query was on its way.
    stale: bool,
    /// The last side seen for each group.
    sides: Vec<ProtectSwitch>,
    repairs: VecDeque<ProtectSwitch>,
}

impl std::fmt::Debug for TunnelSwitches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelSwitches")
            .field("sides", &self.sides)
            .finish_non_exhaustive()
    }
}

impl TunnelSwitches {
    /// The switches of `switches`. With no `client`, there is no repair
    /// until [`TunnelSwitches::set_client`].
    pub fn new(
        switches: Receiver<tunnel_device::ProtectSwitch>,
        client: Option<Arc<Client>>,
    ) -> Self {
        Self {
            switches,
            client,
            query: None,
            stale: false,
            sides: Vec::new(),
            repairs: VecDeque::new(),
        }
    }

    /// True while there is no client for the repair.
    pub fn needs_client(&self) -> bool {
        self.client.is_none()
    }

    /// The client for the repair.
    pub fn set_client(&mut self, client: Arc<Client>) {
        self.client = Some(client);
    }

    /// Records `switch` as the last side seen. True if the side changed.
    fn seen(&mut self, switch: ProtectSwitch) -> bool {
        match self
            .sides
            .iter_mut()
            .find(|seen| seen.group == switch.group)
        {
            Some(seen) if seen.side == switch.side => false,
            Some(seen) => {
                seen.side = switch.side;
                true
            }
            None => {
                self.sides.push(switch);
                true
            }
        }
    }
}

const fn from_tunnel(side: tunnel_types::Side) -> Side {
    match side {
        tunnel_types::Side::Main => Side::Main,
        tunnel_types::Side::Backup => Side::Backup,
    }
}

impl SwitchEvents for TunnelSwitches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        if let Ok(switch) = self.switches.try_recv() {
            let switch = ProtectSwitch {
                group: switch.group.0,
                side: from_tunnel(switch.side),
            };
            self.seen(switch);
            self.stale = self.query.is_some();
            return Some(switch);
        }
        if let Some(reply) = self.query.as_mut().and_then(Query::try_take) {
            self.query = None;
            // A refused or lost query waits for the next check.
            if let (Ok(records), false) = (reply, self.stale) {
                for record in records {
                    let switch = ProtectSwitch {
                        group: record.group.id.0,
                        side: from_tunnel(record.side),
                    };
                    if self.seen(switch) {
                        self.repairs.push_back(switch);
                    }
                }
            }
        }
        self.repairs.pop_front()
    }

    fn check(&mut self) {
        if let (None, Some(client)) = (&self.query, &self.client) {
            self.query = Some(super::control::query(
                client,
                QueryKind::Protection,
                |bytes| tunnel_types::cbor::decode(bytes),
            ));
            self.stale = false;
        }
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
pub struct ClientSelect(pub Arc<Client>);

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

    fn check(&mut self) {
        let slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(io) = slot.as_ref() {
            io.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .check_switches();
        }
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
