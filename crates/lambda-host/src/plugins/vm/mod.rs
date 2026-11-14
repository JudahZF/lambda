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
//! - [`control`]: the operator's restart and reset, over `qmp.sock` and the request files.
//! - [`VmScreen`]: the guest's screen for the clients, from QEMU's VNC server on `vnc.sock`.

mod agent;
mod control;
#[cfg(test)]
mod e2e;
mod host;
mod install;
mod port;
mod rfb;
mod screen;

pub(crate) use agent::AgentLink;
pub(crate) use control::send as send_request;
pub use host::VmConfig;
pub(crate) use host::VmHost;
pub(crate) use install::Spool;
pub(crate) use port::VmPort;
pub use screen::ScreenHandle;
pub(super) use screen::VmScreen;
