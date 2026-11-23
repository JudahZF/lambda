//! The VM half of the plug-in supervisor (plan sections 05, 07 and 08): the agent link, the
//! ports and their owners, dead ports, and the persisted VM catalogue.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lambda_protocol::{VmReport, VmState};
use sp_protocol::control::ControlTarget;
use sp_shared_memory_os::{MonotonicClock, RackRecoverySignal};
use sp_supervisor::{PluginCatalog, WorkerControlSession};
use sp_vm_agent::{Event, Request};

use super::super::catalog::{self, Entry};
use super::super::supervisor::{CONTROL_TIMEOUT, RackId};
use super::{AgentLink, VmPort};

/// An agent without a heartbeat for this long counts as gone (plan section 07).
pub(crate) const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the host tries to reach an agent that is not connected.
const CONNECT_INTERVAL: Duration = Duration::from_secs(1);
/// A VM that QEMU does not run for this long has failed: systemd starts the unit again after
/// 2 s (`RestartSec`), and QEMU opens its sockets within a second of that.
const FAILED_AFTER: Duration = Duration::from_secs(15);

/// The VM's place on the host, from the engine unit's environment (`nix/vm-module.nix`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmConfig {
    /// The runtime directory: the port, agent and worker sockets.
    pub run: PathBuf,
    /// The VM ports: one per real-time vCPU.
    pub ports: u32,
    /// The vCPUs that run Windows, before the real-time ones.
    pub windows_vcpus: u32,
    /// The ID of the D: image of this Lambda release, if known.
    pub image_id: Option<String>,
}

impl VmConfig {
    /// `LAMBDA_VM_RUN`, `LAMBDA_VM_PORTS`, `LAMBDA_VM_WINDOWS_VCPUS` and `LAMBDA_VM_IMAGE_ID`.
    /// `None` without a runtime directory or a port: the host has no VM.
    pub fn from_env() -> Option<Self> {
        let number = |name: &str, default: u32| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(default)
        };
        let config = Self {
            run: std::env::var_os("LAMBDA_VM_RUN")?.into(),
            ports: number("LAMBDA_VM_PORTS", 0).min(sp_shared_memory_os::MAX_VM_PORTS),
            windows_vcpus: number("LAMBDA_VM_WINDOWS_VCPUS", 1).max(1),
            image_id: std::env::var("LAMBDA_VM_IMAGE_ID").ok(),
        };
        (config.ports > 0).then_some(config)
    }

    /// The real-time vCPU of `port`: the vCPUs after the Windows ones, in port order.
    fn audio_cpu(&self, port: u32) -> u32 {
        self.windows_vcpus + port
    }

    /// The Windows vCPUs as a mask.
    fn windows_mask(&self) -> u64 {
        1_u64
            .checked_shl(self.windows_vcpus)
            .map_or(u64::MAX, |bit| bit - 1)
    }
}

/// What one [`VmHost::service`] found.
#[derive(Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one thing that a pass can find, apart from the others"
)]
pub(crate) struct Serviced {
    /// The agent connected: a new VM generation. Every VM lane needs a fresh worker.
    pub(crate) connected: bool,
    /// The agent went away: the VM stopped or restarted.
    pub(crate) lost: bool,
    /// The VM catalogue changed.
    pub(crate) catalogue: bool,
    /// Ports whose worker exited by itself.
    pub(crate) exited: Vec<u32>,
    /// A program started in the guest: an installer whose file is there now.
    pub(crate) started: bool,
    /// Programs that exited, with their exit codes.
    pub(crate) installed: Vec<(String, Option<i32>)>,
    /// Files that did not reach the guest, with the reason.
    pub(crate) failed: Vec<String>,
}

/// A file on its way to the guest, which runs it when it is whole.
struct Upload {
    name: String,
    path: PathBuf,
    file: File,
    offset: u64,
    /// True while a part waits for the agent's answer.
    waiting: bool,
}

/// The VM as the supervisor sees it.
pub(crate) struct VmHost {
    config: VmConfig,
    catalogue: PluginCatalog,
    entries: Vec<Entry>,
    agent: Option<AgentLink>,
    /// A connection that QEMU accepted, whose agent did not answer the hello yet: Windows
    /// still boots.
    greeting: Option<AgentLink>,
    /// The agent's D: image ID.
    image: Option<String>,
    heartbeat: Option<Instant>,
    next_connect: Option<Instant>,
    /// True if QEMU accepted the last connection to the agent's socket.
    qemu: bool,
    /// Since when QEMU refuses connections. `None` while it accepts, and before the first try.
    off_since: Option<Instant>,
    ports: BTreeMap<u32, VmPort>,
    owners: BTreeMap<u32, RackId>,
    dead: BTreeSet<u32>,
    upload: Option<Upload>,
    /// The programs that run in the guest, from uploads. VM racks play their fallback
    /// meanwhile (decision 14.3).
    pub(crate) running: usize,
}

impl VmHost {
    /// The VM side, with the VM catalogue persisted in `dir`. The catalogue gives racks
    /// their runtime before the VM has booted.
    pub(crate) fn new(config: VmConfig, dir: &Path) -> io::Result<Self> {
        let catalogue = PluginCatalog::open(dir.join("vm-catalog.json"))?;
        let entries = catalog::entries(catalogue.entries(), true);
        Ok(Self {
            config,
            catalogue,
            entries,
            agent: None,
            greeting: None,
            image: None,
            heartbeat: None,
            next_connect: None,
            qemu: false,
            off_since: None,
            ports: BTreeMap::new(),
            owners: BTreeMap::new(),
            dead: BTreeSet::new(),
            upload: None,
            running: 0,
        })
    }

    /// The plug-ins installed in the VM.
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// True if the agent runs a D: image of another Lambda release: the VM needs a restart.
    pub(crate) fn update_needed(&self) -> bool {
        matches!((&self.image, &self.config.image_id), (Some(running), Some(wanted)) if running != wanted)
    }

    /// True if VM racks can run: the agent answers, with this release's image.
    pub(crate) fn ready(&self, now: Instant) -> bool {
        !self.update_needed() && self.state(now) == VmState::Ready
    }

    /// The VM's state. The host cannot ask systemd, so a VM that QEMU does not run is off
    /// for [`FAILED_AFTER`], then failed.
    fn state(&self, now: Instant) -> VmState {
        let beating = self
            .heartbeat
            .is_some_and(|beat| now.duration_since(beat) < HEARTBEAT_TIMEOUT);
        match (&self.agent, self.off_since) {
            (Some(_), _) if beating => VmState::Ready,
            (Some(_), _) => VmState::Starting,
            (None, _) if self.qemu => VmState::Starting,
            (None, Some(since)) if now.duration_since(since) >= FAILED_AFTER => VmState::Failed,
            (None, _) => VmState::Off,
        }
    }

    /// The VM for the host report.
    pub(crate) fn report(&self, now: Instant) -> VmReport {
        VmReport {
            state: self.state(now),
            ports: u16::try_from(self.config.ports).unwrap_or(u16::MAX),
            dead_ports: (self.dead.iter())
                .filter_map(|port| u16::try_from(*port).ok())
                .collect(),
            update_needed: self.update_needed(),
            installing: self.upload.is_some() || self.running > 0,
        }
    }

    /// Reaches the agent when it is not connected (a hello once a second), then reads its
    /// events. It does not wait for the agent, except for the scan of the guest after a
    /// new connection: like the scan of the host's plug-in folders, that scan runs on the
    /// supervisor thread.
    pub(crate) fn service(&mut self, now: Instant) -> Serviced {
        let mut serviced = Serviced::default();
        if self.agent.is_none() {
            if self.next_connect.is_none_or(|next| now >= next) {
                self.next_connect = Some(now + CONNECT_INTERVAL);
                self.greet(now);
            }
            if let Some(changed) = self.greeted() {
                serviced.connected = true;
                serviced.catalogue = changed;
            }
        }
        let Some(agent) = &mut self.agent else {
            return serviced;
        };
        for event in agent.drain() {
            match event {
                Event::Heartbeat { .. } => self.heartbeat = Some(now),
                Event::Exited { port, .. } => serviced.exited.push(port),
                Event::Ran { name, code } => {
                    self.running = self.running.saturating_sub(1);
                    serviced.installed.push((name, code));
                }
                Event::Uploaded { name, .. } => {
                    if let Some(upload) = (self.upload.as_mut()).filter(|up| up.name == name) {
                        upload.waiting = false;
                    }
                }
                Event::Error {
                    port: None,
                    message,
                } => {
                    if let Some(upload) = self.upload.take() {
                        let _ = std::fs::remove_file(upload.path);
                        serviced.failed.push(message);
                    }
                }
                _ => {}
            }
        }
        match upload_next(agent, &mut self.upload) {
            Ok(started) => {
                serviced.started = started;
                self.running += usize::from(started);
            }
            Err(error) => {
                if let Some(upload) = self.upload.take() {
                    let _ = std::fs::remove_file(upload.path);
                    serviced.failed.push(format!("{}: {error}", upload.name));
                }
            }
        }
        if agent.closed() {
            // A new VM generation: its ports, workers and programs are new too.
            self.agent = None;
            self.image = None;
            self.heartbeat = None;
            self.ports.clear();
            self.dead.clear();
            self.running = 0;
            if let Some(upload) = self.upload.take() {
                let _ = std::fs::remove_file(upload.path);
            }
            serviced.lost = true;
        }
        serviced
    }

    /// Connects to the agent's port if no connection waits, and sends a hello. While
    /// Windows boots, QEMU accepts the connection and nothing answers, so the hello goes
    /// again with each call.
    fn greet(&mut self, now: Instant) {
        if self.greeting.is_none() {
            self.greeting = AgentLink::connect(&self.config.run.join("agent.sock")).ok();
            self.qemu = self.greeting.is_some();
            if self.qemu {
                self.off_since = None;
            } else {
                self.off_since.get_or_insert(now);
            }
        }
        if (self.greeting.as_mut()).is_some_and(|link| link.send(&Request::Hello).is_err()) {
            self.greeting = None;
        }
    }

    /// Takes the agent's answer to the hello, if it came: its image, then a scan of the
    /// guest. `Some(changed)` on a new connection, with whether the catalogue changed.
    fn greeted(&mut self) -> Option<bool> {
        let link = self.greeting.as_mut()?;
        let image = link.drain().into_iter().find_map(|event| match event {
            Event::Hello { image_id, .. } => Some(image_id),
            _ => None,
        });
        if image.is_none() && link.closed() {
            self.greeting = None;
        }
        self.image = Some(image?);
        let mut agent = self.greeting.take()?;
        let changed = agent
            .scan()
            .is_ok_and(|scans| self.replace_catalogue(scans));
        // The scan can take longer than the heartbeat timeout.
        self.heartbeat = Some(Instant::now());
        self.agent = Some(agent);
        Some(changed)
    }

    /// Gives `rack` a free live port: one that no rack owns and that is not dead.
    pub(crate) fn claim_port(&mut self, rack: RackId) -> Option<u32> {
        let port = (0..self.config.ports)
            .find(|port| !self.owners.contains_key(port) && !self.dead.contains(port))?;
        self.owners.insert(port, rack);
        Some(port)
    }

    /// Ends the worker on `port` and writes fresh banks into the port's region: the lane of
    /// a new worker. A worker that does not exit makes the port dead (the one-owner rule).
    pub(crate) fn open_lane(
        &mut self,
        port: u32,
        clock: MonotonicClock,
        generation: u64,
        recovery: Arc<RackRecoverySignal>,
    ) -> Result<sp_rack_lane::RackLane, String> {
        let agent = self.agent.as_mut().ok_or("the VM is not running")?;
        if !agent.stop(port) {
            self.dead.insert(port);
            return Err(format!(
                "VM port {port} is dead: its old worker did not exit"
            ));
        }
        let vm_port = match self.ports.entry(port) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                VmPort::connect(&self.config.run, port)
                    .map_err(|error| format!("VM port {port}: {error}"))?,
            ),
        };
        vm_port
            .open_lane(clock, generation, recovery)
            .map_err(|error| format!("VM port {port}: {error}"))
    }

    /// Starts the worker of `port` with `arguments` and attaches its control session.
    pub(crate) fn launch(
        &mut self,
        port: u32,
        arguments: &[String],
        target: ControlTarget,
    ) -> Result<WorkerControlSession, String> {
        let audio_cpu = self.config.audio_cpu(port);
        let windows = self.config.windows_mask();
        let agent = self.agent.as_mut().ok_or("the VM is not running")?;
        let pid = agent.start(port, arguments.to_vec(), audio_cpu, windows)?;
        let vm_port = self.ports.get_mut(&port).ok_or("the VM port has no lane")?;
        vm_port.control(pid, arguments, target, CONTROL_TIMEOUT)
    }

    /// Starts the copy of the file at `path` to the guest as `name`. [`Self::service`]
    /// sends it part by part, without a wait, and then runs it in the guest user's
    /// session: its windows show on the VM screen. [`Serviced::started`] and
    /// [`Serviced::installed`] report its start and its exit. The file at `path` is
    /// deleted at the end.
    ///
    /// # Errors
    ///
    /// The VM does not run, another file is on its way, or the file cannot be read.
    pub(crate) fn install(&mut self, name: &str, path: PathBuf) -> Result<(), String> {
        if self.agent.is_none() {
            return Err("the VM is not running".to_owned());
        }
        if self.upload.is_some() {
            return Err("another file is on its way to the VM".to_owned());
        }
        let file = File::open(&path).map_err(|error| error.to_string())?;
        self.upload = Some(Upload {
            name: name.to_owned(),
            path,
            file,
            offset: 0,
            waiting: false,
        });
        Ok(())
    }

    /// Scans the guest again and saves the VM catalogue. True if it changed.
    pub(crate) fn rescan(&mut self) -> Result<bool, String> {
        let agent = self.agent.as_mut().ok_or("the VM is not running")?;
        let scans = agent.scan().map_err(|error| error.to_string())?;
        Ok(self.replace_catalogue(scans))
    }

    fn replace_catalogue(&mut self, scans: Vec<sp_supervisor::CachedScan>) -> bool {
        let before: Vec<_> = self.catalogue.entries().cloned().collect();
        self.catalogue.clear();
        for scan in scans {
            self.catalogue.insert(scan);
        }
        let after: Vec<_> = self.catalogue.entries().cloned().collect();
        let _ = self.catalogue.save();
        self.entries = catalog::entries(self.catalogue.entries(), true);
        before != after
    }

    /// Ends the worker of `port` before a replacement on the same port. False if it did not
    /// exit: the port is dead. Without an agent it is false too, and the port stays as it
    /// is: the VM stopped, and its workers with it.
    pub(crate) fn stop_worker(&mut self, port: u32) -> bool {
        let Some(agent) = &mut self.agent else {
            return false;
        };
        let stopped = agent.stop(port);
        if !stopped {
            self.dead.insert(port);
        }
        stopped
    }

    /// The supervisor's own handles to `port`'s two banks, for the resets of a replacement.
    /// They map the region that [`Self::open_lane`] wrote and write nothing themselves.
    pub(crate) fn bank_handles(
        &mut self,
        port: u32,
    ) -> Result<[sp_shared_memory_os::SharedMemoryRegion; 2], String> {
        let vm_port = self.ports.get_mut(&port).ok_or("the VM port has no lane")?;
        vm_port
            .bank_handles()
            .map_err(|error| format!("VM port {port}: {error}"))
    }

    /// Ends the worker of `port` and frees the port. A worker that does not exit makes the
    /// port dead. A dead port's worker gets no second stop: the agent would not answer.
    pub(crate) fn release(&mut self, port: u32) {
        self.owners.remove(&port);
        if !self.dead.contains(&port)
            && let Some(agent) = &mut self.agent
            && !agent.stop(port)
        {
            self.dead.insert(port);
        }
    }
}

/// Sends the next part of `upload` when the agent took the one before, or runs the file
/// after its last part. Returns true when the file runs: the upload is over then.
fn upload_next(agent: &mut AgentLink, upload: &mut Option<Upload>) -> io::Result<bool> {
    use base64::Engine as _;

    let Some(next) = upload.as_mut().filter(|upload| !upload.waiting) else {
        return Ok(false);
    };
    let mut part = vec![0; sp_vm_agent::UPLOAD_CHUNK];
    let length = next.file.read(&mut part)?;
    // An empty file is one empty part, so the file exists in the guest.
    if length > 0 || next.offset == 0 {
        agent.send(&Request::Upload {
            name: next.name.clone(),
            offset: next.offset,
            data: base64::engine::general_purpose::STANDARD.encode(&part[..length]),
        })?;
        next.offset += length as u64;
        next.waiting = true;
        // The agent's answer starts the next part; an empty file has no next part.
        if length > 0 {
            return Ok(false);
        }
    }
    agent.send(&Request::Run {
        name: next.name.clone(),
    })?;
    let _ = std::fs::remove_file(&next.path);
    *upload = None;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    /// The host cannot ask systemd: a VM that QEMU does not run is off, then failed after
    /// [`FAILED_AFTER`]; a VM whose QEMU accepts the agent's socket is starting.
    #[test]
    fn the_vm_state_follows_qemu_and_time() {
        let run = std::env::temp_dir().join(format!("lambda-vm-state-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&run).unwrap();
        let config = VmConfig {
            run: run.clone(),
            ports: 2,
            windows_vcpus: 1,
            image_id: None,
        };
        let mut vm = VmHost::new(config, &run).unwrap();
        let start = Instant::now();
        assert_eq!(vm.report(start).state, VmState::Off);
        vm.service(start);
        assert_eq!(vm.report(start).state, VmState::Off);
        let later = start + FAILED_AFTER;
        vm.service(later);
        let report = vm.report(later);
        assert_eq!(report.state, VmState::Failed);
        assert_eq!((report.ports, report.installing), (2, false));

        // QEMU accepts and closes at once: the agent does not answer yet.
        let listener = UnixListener::bind(run.join("agent.sock")).unwrap();
        let qemu = std::thread::spawn(move || drop(listener.accept()));
        let again = later + CONNECT_INTERVAL;
        vm.service(again);
        qemu.join().unwrap();
        assert_eq!(vm.report(again).state, VmState::Starting);
        std::fs::remove_dir_all(run).unwrap();
    }

    /// A stand-in for the guest agent on `agent.sock`. It reads nothing until `go` says
    /// so (Windows still boots); then it answers the hello, the scan and each upload, and
    /// reports each program that it "ran". Returns the requests that it got.
    fn agent(listener: UnixListener, go: mpsc::Receiver<()>) -> thread::JoinHandle<Vec<Request>> {
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            go.recv().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut requests = Vec::new();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let request = Request::from_line(&line).unwrap();
                let answer = match &request {
                    Request::Hello => Some(Event::Hello {
                        image_id: "image-1".into(),
                        workers: Vec::new(),
                    }),
                    Request::Scan => Some(Event::ScanDone { bundles: 0 }),
                    Request::Upload { name, offset, .. } => Some(Event::Uploaded {
                        name: name.clone(),
                        size: *offset,
                    }),
                    Request::Run { name } => Some(Event::Ran {
                        name: name.clone(),
                        code: Some(0),
                    }),
                    _ => None,
                };
                requests.push(request);
                if let Some(answer) = answer
                    && writer.write_all(&answer.to_line()).is_err()
                {
                    break;
                }
            }
            requests
        })
    }

    /// Defect: the supervisor waited up to 10 s for the agent's hello about once a second
    /// while Windows booted. A service pass never waits for the agent: not for the hello,
    /// and not for the parts of an installer, which go to the guest one per answer.
    #[test]
    fn a_pass_does_not_wait_for_the_agent_and_an_installer_goes_up_in_parts() {
        use base64::Engine as _;

        let run = std::env::temp_dir().join(format!("lambda-vm-agent-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&run).unwrap();
        let (go, wait) = mpsc::channel();
        let guest = agent(UnixListener::bind(run.join("agent.sock")).unwrap(), wait);
        let config = VmConfig {
            run: run.clone(),
            ports: 2,
            windows_vcpus: 1,
            image_id: Some("image-1".into()),
        };
        let mut vm = VmHost::new(config, &run).unwrap();
        // Passes at the supervisor's pace, until `done` or 5 s.
        let pass = |vm: &mut VmHost, done: &dyn Fn(&Serviced) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let serviced = vm.service(Instant::now());
                if done(&serviced) {
                    return serviced;
                }
                assert!(
                    Instant::now() < deadline,
                    "the pass did not come: {serviced:?}"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };

        let before = Instant::now();
        assert_eq!(vm.service(before), Serviced::default());
        assert!(
            before.elapsed() < Duration::from_millis(500),
            "the hello waited"
        );
        assert_eq!(vm.report(Instant::now()).state, VmState::Starting);
        go.send(()).unwrap();
        pass(&mut vm, &|serviced| serviced.connected);
        assert!(vm.ready(Instant::now()));

        // 100 KiB: three parts.
        let bytes: Vec<u8> = (0..100 * 1024_u32).map(|i| (i % 251) as u8).collect();
        let path = run.join("Setup.exe");
        std::fs::write(&path, &bytes).unwrap();
        vm.install("Setup.exe", path.clone()).unwrap();
        assert!(
            vm.install("Other.exe", path.clone()).is_err(),
            "one at a time"
        );
        assert!(vm.report(Instant::now()).installing);
        pass(&mut vm, &|serviced| serviced.started);
        assert_eq!(vm.running, 1);
        assert!(!path.exists(), "the host's copy is deleted");
        let ended = pass(&mut vm, &|serviced| !serviced.installed.is_empty());
        assert_eq!(ended.installed, [("Setup.exe".to_owned(), Some(0))]);
        assert!(!vm.report(Instant::now()).installing);

        drop(vm);
        let requests = guest.join().unwrap();
        let mut sent = Vec::new();
        let mut offsets = Vec::new();
        for request in &requests {
            if let Request::Upload { offset, data, .. } = request {
                offsets.push(*offset);
                sent.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .unwrap(),
                );
            }
        }
        assert_eq!(offsets, [0, 48 * 1024, 96 * 1024]);
        assert_eq!(sent, bytes);
        assert_eq!(
            requests.last(),
            Some(&Request::Run {
                name: "Setup.exe".into()
            })
        );
        std::fs::remove_dir_all(run).unwrap();
    }
}
