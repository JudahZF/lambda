//! The Windows plug-in VM, host side (`plans/2026-11-06-windows-plugin-vm.html`, sections 05
//! and 08).
//!
//! `lambda-vm.service` runs QEMU and one port server per VM port. The engine reaches them
//! through the sockets in `LAMBDA_VM_RUN` (`/run/lambda-vm`):
//!
//! - [`AgentLink`]: the guest agent on `agent.sock`. It starts and stops one worker per VM
//!   port, reports exits, and sends a heartbeat.
//! - [`VmHost`]: the supervisor's VM half: ports and their owners, dead ports, the
//!   persisted VM catalogue.
//! - [`VmPort`]: one VM port. A peer of `portN.sock` gives the rack's banks and the guest's
//!   doorbell; `workerN.sock` carries the worker's control session through the agent.

mod agent;
#[cfg(test)]
mod e2e;
mod host;
mod port;

pub(crate) use agent::AgentLink;
pub use host::VmConfig;
pub(crate) use host::{HEARTBEAT_TIMEOUT, Serviced, VmHost};
pub(crate) use port::VmPort;
