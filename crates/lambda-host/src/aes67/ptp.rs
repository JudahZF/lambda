//! The PTP port: the Tunnel PTP driver with the open profile (IEEE 1588
//! default profile, as AES67 uses it) on the AES67 interface.

use std::sync::Arc;
use std::task::Waker;

use lambda_model::PtpDomain;
use lambda_protocol::{ClockIdentity, EngineId, PtpState};
use tunnel_host::config::Ports;
use tunnel_host::driver::DriverClass;
use tunnel_host::net::Interfaces;
use tunnel_host::ptp::driver::{PtpDriver, PtpSetup};
use tunnel_host::ptp::hardware::TimeBase;
use tunnel_host::ptp::messages::{self, PtpCommand, PtpControlEnds, PtpEvent, PtpStatus};
use tunnel_host::ptp_clock::{PtpClock, PtpClockWriter};
use tunnel_host::runtime::thread::ThreadRuntime;
use tunnel_host::runtime::{Runtime, WorkerSpec};
use tunnel_host::store::MemoryStore;
use tunnel_ptp::{ClockConfig, OpenMaster, Profile, StoredClock};
use tunnel_types::{ClockRole, ClockState, DeviceId, Epoch, Interface, LatencyClass};

use super::Aes67Error;

/// TAI − UTC since 2017. A master announces it; a follower takes the
/// master's value.
const UTC_OFFSET: i16 = 37;

/// What the PTP port reports at a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PtpView {
    pub state: PtpState,
    /// The grandmaster: this host while it is master.
    pub grandmaster: Option<ClockIdentity>,
    /// The offset from the grandmaster while following.
    pub offset_ns: Option<i64>,
}

/// The PTP port of the AES67 interface. Dropping it stops the PTP thread
/// and closes its sockets.
pub(super) struct PtpPort {
    control: PtpControlEnds,
    clock: PtpClock,
    /// `CLOCK_MONOTONIC` of host time 0, in ns.
    origin: u64,
    device: DeviceId,
    domain: PtpDomain,
    master: Option<u8>,
    /// The answer to the last status request.
    status: Option<PtpStatus>,
    /// Status requests sent and not yet answered. The driver answers each
    /// one, in order.
    asked: u32,
    /// Of those, the ones asked before the last start: their answers are
    /// for the old clock.
    stale: u32,
    /// The last grandmaster while locked or master, on this domain. Holdover
    /// keeps it, so the sends stay announced. Without it, holdover follows
    /// no lock and counts as unlocked.
    grandmaster: Option<ClockIdentity>,
    /// Owns the PTP thread.
    _runtime: ThreadRuntime,
}

impl PtpPort {
    /// Binds UDP 319 and 320 on `interface` and starts the clock on
    /// `domain`: master-capable with priority1 `master`, or follow only.
    /// The clock identity comes from the engine ID, so it is the same at
    /// each start.
    ///
    /// # Errors
    ///
    /// A PTP port cannot be bound (it needs `CAP_NET_BIND_SERVICE`), or
    /// the thread did not start.
    pub(super) fn start(
        interface: Interface,
        engine: EngineId,
        domain: PtpDomain,
        master: Option<u8>,
    ) -> Result<Self, Aes67Error> {
        let ptp_error = |error: &dyn std::fmt::Display| Aes67Error::Ptp {
            address: interface.address,
            reason: error.to_string(),
        };
        let mut runtime = ThreadRuntime::new(Interfaces {
            a: interface,
            b: None,
        });
        let mut worker = runtime
            .worker(WorkerSpec {
                name: "lambda-ptp",
                class: DriverClass::Timing,
            })
            .map_err(|error| ptp_error(&error))?;
        // The control thread polls the events at each check: no waker.
        let (control, ends) = messages::wire(worker.waker.clone(), Waker::noop().clone());
        let writer = PtpClockWriter::new();
        let clock = writer.reader();
        let host_clock = runtime.clock();
        let driver = PtpDriver::new(
            &mut worker.net,
            PtpSetup {
                ports: Ports::default(),
                ends,
                clock: writer,
                host_clock: host_clock.clone(),
                // The open profile stores nothing.
                store: Arc::new(MemoryStore::new()),
                time: TimeBase::Software,
            },
        )
        .map_err(|error| ptp_error(&error))?;
        runtime
            .start(worker, Box::new(driver))
            .map_err(|error| ptp_error(&error))?;
        let origin =
            tunnel_os::batch::monotonic_nanos().saturating_sub(host_clock.now().as_nanos());
        let bytes = engine.0.as_bytes();
        // An EUI-64, locally administered, from the random bits of the ID.
        let device = DeviceId([
            (bytes[10] & 0xfc) | 0x02,
            bytes[11],
            bytes[12],
            0xff,
            0xfe,
            bytes[13],
            bytes[14],
            bytes[15],
        ]);
        let mut port = Self {
            control,
            clock,
            origin,
            device,
            domain,
            master,
            status: None,
            asked: 0,
            stale: 0,
            grandmaster: None,
            _runtime: runtime,
        };
        port.run();
        Ok(port)
    }

    /// Starts the clock machine, or starts it again with new settings.
    fn run(&mut self) {
        let mut seed = [0; 8];
        // A fixed seed only makes the message timing of two hosts alike.
        let _ = getrandom::fill(&mut seed);
        self.control.commands.send(PtpCommand::Start {
            config: ClockConfig {
                device_id: self.device,
                domain: self.domain.get(),
                profile: Profile::Open {
                    master: self.master.map(|priority1| OpenMaster {
                        priority1,
                        ..OpenMaster::default()
                    }),
                },
                latency_class: LatencyClass::Host,
                transparent_clocks: false,
                utc_offset: Some(UTC_OFFSET),
                seed: u64::from_le_bytes(seed),
            },
            stored: StoredClock {
                role: ClockRole {
                    priority1: ClockRole::PRIORITY1_NOT_MASTER_CAPABLE,
                    priority2: ClockRole::PRIORITY2_DEFAULT,
                },
                epoch: Epoch(0),
            },
        });
        self.status = None;
        self.stale = self.asked;
    }

    /// Follows the show's domain: a new domain starts the clock again.
    pub(super) fn set_domain(&mut self, domain: PtpDomain) {
        if domain != self.domain {
            self.domain = domain;
            self.grandmaster = None;
            self.run();
        }
    }

    /// The media timeline, for the block thread.
    pub(super) fn clock(&self) -> PtpClock {
        self.clock.clone()
    }

    /// `CLOCK_MONOTONIC` of host time 0, in ns.
    pub(super) fn origin(&self) -> u64 {
        self.origin
    }

    pub(super) fn domain(&self) -> PtpDomain {
        self.domain
    }

    /// This host's clock identity.
    pub(super) fn identity(&self) -> ClockIdentity {
        ClockIdentity(self.device.0)
    }

    /// Takes the answer to the last status request and asks again.
    /// Control thread, at each check.
    pub(super) fn poll(&mut self) -> PtpView {
        while let Some(event) = self.control.events.try_recv() {
            if let PtpEvent::Status(status) = event {
                self.asked = self.asked.saturating_sub(1);
                if self.stale > 0 {
                    self.stale -= 1;
                } else {
                    self.status = status;
                }
            }
        }
        if self.control.commands.send(PtpCommand::TakeStatus) {
            self.asked += 1;
        }
        let Some(status) = self.status else {
            return PtpView {
                state: PtpState::Unlocked,
                grandmaster: None,
                offset_ns: None,
            };
        };
        // Acquiring follows a parent whose offset is not yet within bound:
        // the timeline may still step. Tunnel also holds over a parent lost
        // while acquiring: that holdover follows no lock.
        let state = match status.state {
            ClockState::Locked => PtpState::Following,
            ClockState::Holdover if self.grandmaster.is_some() => PtpState::Holdover,
            ClockState::Claiming | ClockState::Master => PtpState::Master,
            ClockState::Listening | ClockState::Acquiring | ClockState::Holdover => {
                PtpState::Unlocked
            }
        };
        self.grandmaster = match state {
            PtpState::Master => Some(self.identity()),
            PtpState::Following => status.grandmaster.map(|id| ClockIdentity(id.0)),
            PtpState::Holdover => self.grandmaster,
            PtpState::Unlocked => None,
        };
        PtpView {
            state,
            grandmaster: self.grandmaster,
            offset_ns: (state == PtpState::Following).then_some(i64::from(status.offset_ns)),
        }
    }
}
