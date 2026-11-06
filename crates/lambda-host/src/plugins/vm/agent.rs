//! The link to the guest agent (`sp_vm_agent`): JSON lines on `agent.sock`.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use sp_supervisor::{BundleFingerprint, CachedScan, remote_windows_scan};
use sp_vm_agent::{Event, Request, SCAN_TIMEOUT, STOP_TIMEOUT};

/// How long the agent may take to answer a start: the worker process starts, nothing more.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// The agent connection. A reader thread parses events; this side sends requests.
pub(crate) struct AgentLink {
    writer: UnixStream,
    events: Receiver<Event>,
    /// Events that arrived while a wait looked for another one.
    backlog: VecDeque<Event>,
    /// True once the reader thread has ended: the agent's port closed.
    closed: bool,
}

impl AgentLink {
    /// Connects to the agent's port.
    pub(crate) fn connect(socket: &Path) -> io::Result<Self> {
        let writer = UnixStream::connect(socket)?;
        let reader = BufReader::new(writer.try_clone()?);
        let (sender, events) = mpsc::channel();
        thread::Builder::new()
            .name("lambda-vm-agent".to_owned())
            .spawn(move || {
                for line in reader.lines() {
                    let Ok(line) = line else { return };
                    if let Ok(event) = Event::from_line(&line)
                        && sender.send(event).is_err()
                    {
                        return;
                    }
                }
            })?;
        Ok(Self {
            writer,
            events,
            backlog: VecDeque::new(),
            closed: false,
        })
    }

    fn send(&mut self, request: &Request) -> io::Result<()> {
        self.writer.write_all(&request.to_line())
    }

    /// Waits up to `timeout` for the first event that `wanted` takes. Other events stay for
    /// [`Self::drain`]. `None` on a timeout or a closed link.
    fn wait(&mut self, timeout: Duration, wanted: impl Fn(&Event) -> bool) -> Option<Event> {
        if let Some(index) = self.backlog.iter().position(&wanted) {
            return self.backlog.remove(index);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) if wanted(&event) => return Some(event),
                Ok(event) => self.backlog.push_back(event),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {
                    self.closed = true;
                    return None;
                }
            }
        }
    }

    /// Every event that no wait took, in order.
    pub(crate) fn drain(&mut self) -> Vec<Event> {
        let mut events: Vec<Event> = self.backlog.drain(..).collect();
        loop {
            match self.events.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => return events,
                Err(TryRecvError::Disconnected) => {
                    self.closed = true;
                    return events;
                }
            }
        }
    }

    /// True once the agent's port has closed: the VM stopped or restarted.
    pub(crate) fn closed(&self) -> bool {
        self.closed
    }

    /// The agent's image ID and the ports that have a worker.
    pub(crate) fn hello(&mut self) -> io::Result<(String, Vec<u32>)> {
        self.send(&Request::Hello)?;
        match self.wait(START_TIMEOUT, |event| matches!(event, Event::Hello { .. })) {
            Some(Event::Hello { image_id, workers }) => Ok((image_id, workers)),
            _ => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the agent did not answer",
            )),
        }
    }

    /// Starts a worker on `port` and returns its guest process ID. The agent first ends any
    /// worker there. `audio_cpu` is the port's real-time vCPU and `windows_cpus` the mask
    /// of the Windows vCPUs, for the worker's other threads.
    pub(crate) fn start(
        &mut self,
        port: u32,
        args: Vec<String>,
        audio_cpu: u32,
        windows_cpus: u64,
    ) -> Result<u32, String> {
        self.send(&Request::Start {
            port,
            args,
            audio_cpu: Some(audio_cpu),
            windows_cpus: Some(windows_cpus),
        })
        .map_err(|error| format!("agent: {error}"))?;
        let answer = self.wait(START_TIMEOUT, |event| match event {
            Event::Started { port: p, .. } | Event::Stopped { port: p, .. } => *p == port,
            Event::Error { port: p, .. } => *p == Some(port),
            _ => false,
        });
        match answer {
            Some(Event::Started { pid, .. }) => Ok(pid),
            Some(Event::Stopped { .. }) => Err(format!(
                "VM port {port} is dead: its old worker did not exit"
            )),
            Some(Event::Error { message, .. }) => Err(message),
            _ => Err("the agent did not answer".to_owned()),
        }
    }

    /// Ends the worker on `port`. True if no worker runs there now (the port is free); false
    /// if the process did not exit in time or the agent did not answer (the port is dead).
    pub(crate) fn stop(&mut self, port: u32) -> bool {
        if self.send(&Request::Stop { port }).is_err() {
            return false;
        }
        let answer = self.wait(
            STOP_TIMEOUT + Duration::from_secs(2),
            |event| matches!(event, Event::Stopped { port: p, .. } if *p == port),
        );
        matches!(answer, Some(Event::Stopped { exited: true, .. }))
    }

    /// Scans the guest's VST3 bundles and returns one catalogue entry per bundle, with the
    /// guest path. Waits up to [`SCAN_TIMEOUT`] for each bundle.
    pub(crate) fn scan(&mut self) -> io::Result<Vec<CachedScan>> {
        self.send(&Request::Scan)?;
        let mut scans = Vec::new();
        loop {
            let event = self.wait(SCAN_TIMEOUT + Duration::from_secs(5), |event| {
                matches!(event, Event::Scanned { .. } | Event::ScanDone { .. })
            });
            match event {
                Some(Event::Scanned {
                    bundle,
                    fingerprint,
                    code,
                    timed_out,
                    report,
                }) => scans.push(remote_windows_scan(
                    PathBuf::from(bundle),
                    BundleFingerprint {
                        algorithm: "sp-vm-agent-sha256".to_owned(),
                        digest: fingerprint,
                    },
                    code,
                    timed_out,
                    report.as_deref().map(str::as_bytes),
                )),
                Some(_) => return Ok(scans),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the agent's scan did not end",
                    ));
                }
            }
        }
    }

    /// Uploads `bytes` as the file `name` and runs it in the guest user's session. Returns
    /// once it runs; [`Event::Ran`] comes when it exits.
    pub(crate) fn install(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        for upload in Request::uploads(name, bytes) {
            self.send(&upload)
                .map_err(|error| format!("agent: {error}"))?;
            let written = self.wait(START_TIMEOUT, |event| {
                matches!(
                    event,
                    Event::Uploaded { .. } | Event::Error { port: None, .. }
                )
            });
            match written {
                Some(Event::Uploaded { .. }) => {}
                Some(Event::Error { message, .. }) => return Err(message),
                _ => return Err("the agent did not answer".to_owned()),
            }
        }
        self.send(&Request::Run {
            name: name.to_owned(),
        })
        .map_err(|error| format!("agent: {error}"))
    }
}

impl Drop for AgentLink {
    /// Closes the socket, so the reader thread ends and QEMU, which takes one connection at
    /// a time on the agent's port, accepts the next one.
    fn drop(&mut self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}
