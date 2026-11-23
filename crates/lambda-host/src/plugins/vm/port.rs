//! One VM port: its port server peer, its rack's banks, and its worker's control session.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sp_ivshmem::PortPeer;
use sp_protocol::control::ControlTarget;
use sp_shared_memory_os::{
    MonotonicClock, RackRecoverySignal, SharedMemoryRegion, attach_port_bank,
};
use sp_supervisor::WorkerControlSession;

/// A VM port as the engine sees it. The guest is the port server's only other peer: QEMU.
pub(crate) struct VmPort {
    index: u32,
    peer: PortPeer,
    run: PathBuf,
    /// The current worker control connection. QEMU serves one client per socket, and an
    /// old session's reader thread keeps its connection open: a new session shuts it first.
    control: Option<UnixStream>,
}

impl VmPort {
    /// Connects to the server of port `index` in the runtime directory `run`.
    pub(crate) fn connect(run: &Path, index: u32) -> io::Result<Self> {
        Ok(Self {
            index,
            peer: PortPeer::connect(&run.join(format!("port{index}.sock")), 1)?,
            run: run.to_owned(),
            control: None,
        })
    }

    /// The guest's peer ID, or `None` while QEMU is not connected.
    ///
    /// # Errors
    ///
    /// Returns an error when the port server has gone: the VM unit stopped.
    pub(crate) fn guest(&mut self) -> io::Result<Option<u16>> {
        self.peer.poll_events()?;
        Ok(self.peer.only_other_peer())
    }

    /// Writes fresh banks into the port's region and makes the rack lane over them, with
    /// `generation` on the active bank. Call it only after the agent has confirmed that no
    /// worker runs on the port.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` without a guest, and the error of the mapping.
    pub(crate) fn open_lane(
        &mut self,
        clock: MonotonicClock,
        generation: u64,
        recovery: Arc<RackRecoverySignal>,
    ) -> io::Result<sp_rack_lane::RackLane> {
        let guest = self
            .guest()?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "the VM is not running"))?;
        let doorbell = self.peer.doorbell(guest, 0)?;
        sp_rack_lane::RackLane::over_vm_port(
            clock,
            self.peer.memory().try_clone_to_owned()?,
            self.index,
            generation,
            doorbell.as_fd(),
            recovery,
        )
    }

    /// Handles to the two banks of the region that [`Self::open_lane`] wrote: a second
    /// mapping that writes nothing, for the supervisor's bank resets.
    pub(crate) fn bank_handles(&mut self) -> io::Result<[SharedMemoryRegion; 2]> {
        let guest = self
            .guest()?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "the VM is not running"))?;
        let handle = |bank| {
            let doorbell: OwnedFd = self.peer.doorbell(guest, 0)?.into();
            attach_port_bank(
                self.peer.memory().try_clone_to_owned()?,
                self.index,
                bank,
                doorbell,
            )
        };
        Ok([handle(0)?, handle(1)?])
    }

    /// The control session of the worker that the agent started on this port, as guest
    /// process `pid` with `arguments`.
    pub(crate) fn control(
        &mut self,
        pid: u32,
        arguments: &[String],
        target: ControlTarget,
        timeout: Duration,
    ) -> Result<WorkerControlSession, String> {
        if let Some(old) = self.control.take() {
            let _ = old.shutdown(std::net::Shutdown::Both);
        }
        let socket = self.run.join(format!("worker{}.sock", self.index));
        let stream = UnixStream::connect(&socket)
            .map_err(|error| format!("{}: {error}", socket.display()))?;
        self.control = Some(stream.try_clone().map_err(|error| error.to_string())?);
        let requests = stream.try_clone().map_err(|error| error.to_string())?;
        WorkerControlSession::attach_remote(
            u64::from(pid),
            requests,
            stream,
            arguments,
            target,
            timeout,
        )
        .map_err(|error| format!("the VM worker did not answer: {error}"))
    }
}

#[cfg(test)]
mod tests {
    //! A host process plays the guest: it connects to a real port server, attaches to the
    //! bank once the host has written it, waits on its doorbell and answers each request with
    //! its input. Correctness only (plan section 11, "Fake guest peer").

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use sp_ivshmem::{PortPeer, PortServer};
    use sp_protocol::{BlockTicket, SlotState};
    use sp_rack_lane::GateOutcome;
    use sp_shared_memory_os::{
        MonotonicClock, RackRecoverySignal, attach_port_bank, port_region_bytes,
    };

    use super::VmPort;

    struct Running(Arc<AtomicBool>, Option<JoinHandle<()>>);

    impl Drop for Running {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
            if let Some(thread) = self.1.take() {
                let _ = thread.join();
            }
        }
    }

    fn server(run: &std::path::Path) -> Running {
        let mut server =
            PortServer::bind(&run.join("port0.sock"), port_region_bytes(), 1).expect("port server");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        Running(
            stop,
            Some(std::thread::spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    server
                        .serve_once(Some(Duration::from_millis(5)))
                        .expect("serve");
                }
            })),
        )
    }

    /// The fake guest: echo each request on bank 0 of port 0.
    fn guest(run: &std::path::Path) -> Running {
        let peer = PortPeer::connect(&run.join("port0.sock"), 1).expect("guest peer");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        Running(
            stop,
            Some(std::thread::spawn(move || {
                let clock = MonotonicClock::new().expect("clock");
                let mut region = loop {
                    let attached = attach_port_bank(
                        peer.memory().try_clone_to_owned().expect("memory"),
                        0,
                        0,
                        peer.interrupt(0).expect("interrupt").into(),
                    );
                    match attached {
                        Ok(region) => break region,
                        Err(_) if !flag.load(Ordering::Relaxed) => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => return,
                    }
                };
                while !flag.load(Ordering::Relaxed) {
                    let observed = region.request_wake_sequence();
                    let slot = region.bank_mut().slot_mut(0).expect("slot 0");
                    if slot.metadata.state() == Ok(SlotState::Requested) {
                        let ticket = BlockTicket {
                            generation: slot.metadata.request_generation.load(Ordering::Acquire),
                            sequence: slot.metadata.request_sequence.load(Ordering::Acquire),
                        };
                        let tick = clock.now_ticks();
                        if slot.claim_ticket_for_processing_at(1, ticket, tick).is_ok() {
                            let frames = slot.metadata.frame_count as usize;
                            for channel in 0..slot.output_audio.len() {
                                slot.output_audio[channel][..frames]
                                    .copy_from_slice(&slot.input_audio[channel][..frames]);
                            }
                            slot.publish_completion_at(1, ticket, clock.now_ticks())
                                .expect("completion");
                        }
                        continue;
                    }
                    let _ = region.wait_for_request(observed, Duration::from_millis(5));
                }
            })),
        )
    }

    #[test]
    #[allow(clippy::float_cmp, reason = "the fake guest returns the same samples")]
    fn a_lane_over_a_vm_port_gets_its_requests_answered_by_the_guest() {
        let run = std::env::temp_dir().join(format!("lambda-vm-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        std::fs::create_dir_all(&run).expect("run directory");
        let _server = server(&run);
        let mut port = VmPort::connect(&run, 0).expect("host peer");
        let _guest = guest(&run);

        let deadline = Instant::now() + Duration::from_secs(2);
        while port.guest().expect("events").is_none() {
            assert!(Instant::now() < deadline, "the guest did not connect");
            std::thread::sleep(Duration::from_millis(1));
        }
        let clock = MonotonicClock::new().expect("clock");
        let recovery = Arc::new(RackRecoverySignal::new());
        let mut lane = port.open_lane(clock, 7, recovery).expect("lane");

        for block in 1..=50 {
            lane.begin_block(block);
            let value = f32::from(u16::try_from(block).unwrap_or_default());
            let published = lane.publish(block, None, |slot| {
                slot.input_audio[0][..32].fill(value);
                slot.input_audio[1][..32].fill(-value);
                sp_protocol::BlockRequest {
                    frame_count: 32,
                    input_channel_count: 2,
                    output_channel_count: 2,
                    midi_event_count: 0,
                    event_count: 0,
                    flags: 0,
                    sidechain_slots: 0,
                }
            });
            assert!(published, "block {block} was not published");
            lane.wake();
            let deadline = Instant::now() + Duration::from_secs(1);
            while lane.poll(block) == GateOutcome::Awaiting {
                assert!(Instant::now() < deadline, "block {block} got no completion");
                std::hint::spin_loop();
            }
            let wet = lane.wet().expect("wet output");
            assert_eq!(wet[0], value, "block {block}: left");
            assert_eq!(wet[1], -value, "block {block}: right");
            lane.end_block();
        }
        let _ = std::fs::remove_dir_all(&run);
    }

    /// The NixOS module and the V0 harness start the port servers and QEMU, so each
    /// repeats two numbers of Superposition's port layout: the size of a port's region and
    /// the PCI device of port 0. They must stay equal to the library's.
    #[test]
    fn the_vm_scripts_use_the_port_layout_of_superposition() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let number = |file: &str, before: &str| -> u64 {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let (_, rest) = (text.split_once(before)).unwrap_or_else(|| panic!("{file}: {before}"));
            let digits: String = (rest.trim_start_matches('"').chars())
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().unwrap()
        };
        for (file, bytes, device) in [
            (
                "nix/vm-module.nix",
                "LAMBDA_VM_REGION_BYTES = ",
                "LAMBDA_VM_FIRST_PCI_DEVICE = ",
            ),
            ("tools/vm-v0/vm.sh", "region_bytes=", "first_port_device="),
        ] {
            assert_eq!(
                number(file, bytes),
                sp_shared_memory_os::port_region_bytes(),
                "{file}"
            );
            assert_eq!(
                number(file, device),
                u64::from(sp_shared_memory_os::VM_PORT_FIRST_PCI_DEVICE),
                "{file}"
            );
        }
    }
}
