//! Shared parts of the tests that run against a private JACK server: dummy
//! driver, 48 or 96 kHz, 64 frames, 8 inputs and 8 outputs, a unique server
//! name. No test uses the user's audio server.
//!
//! libjack reads `JACK_DEFAULT_SERVER` from the environment, and the
//! workspace forbids the `unsafe` call that sets it. So each test runs its
//! body in a child test process that gets the variable.

#![allow(dead_code, reason = "each test binary uses a part of this module")]

use std::collections::VecDeque;
use std::env;
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{self, Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use lambda_client::RemoteLink;
use lambda_host::audio::ClockInfo;
use lambda_host::clients::ClientHandle;
use lambda_host::host::ClockStatus;
use lambda_host::{Calibration, DataDir, Host, HostConfig};
use lambda_model::SampleRate;
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, PROTOCOL_VERSION, Request, RequestId, Response,
    RunId,
};

const CHILD: &str = "LAMBDA_HOST_TEST_CHILD";
const SERVER: &str = "JACK_DEFAULT_SERVER";

/// How long a test waits for one event.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// The JACK period, in frames.
pub const PERIOD: u32 = 64;

/// Runs `body` with the private server name in a child test process.
/// `tag` keeps the name short: JACK's socket path has a length limit.
/// Children run one at a time: jack2 clients sometimes hang when several
/// new servers start at once.
pub fn in_private_jack(test: &str, tag: &str, body: impl FnOnce(&str)) {
    in_private_jack_with(test, tag, &[], body);
}

/// [`in_private_jack`] with more environment variables for the child.
pub fn in_private_jack_with(
    test: &str,
    tag: &str,
    vars: &[(&str, std::ffi::OsString)],
    body: impl FnOnce(&str),
) {
    static ONE_SERVER: Mutex<()> = Mutex::new(());
    if env::var_os(CHILD).is_some() {
        body(&env::var(SERVER).unwrap());
        return;
    }
    let _one = ONE_SERVER.lock().unwrap_or_else(PoisonError::into_inner);
    let status = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--include-ignored", "--nocapture"])
        .env(CHILD, "1")
        .env(SERVER, format!("lh-{}-{tag}", process::id()))
        .envs(vars.iter().map(|(key, value)| (*key, value)))
        .status()
        .unwrap();
    assert!(status.success(), "the child test process failed");
}

/// A private JACK server. Dropping it stops it.
pub struct Jackd {
    child: Child,
    log: PathBuf,
}

impl Jackd {
    /// Starts the server at `rate` and waits until a client can connect.
    /// Returns the server and its device name, as a show's clock source
    /// names it.
    pub fn start(name: &str, rate: SampleRate) -> (Self, String) {
        Self::start_with(name, rate, PERIOD)
    }

    /// [`Jackd::start`] with another period.
    pub fn start_with(name: &str, rate: SampleRate, period: u32) -> (Self, String) {
        let log = env::temp_dir().join(format!("{name}.log"));
        let file = File::create(&log).unwrap();
        // The dummy driver waits one period of real time per cycle.
        let wait_us = u64::from(period) * 1_000_000 / u64::from(rate.hz());
        let child = Command::new("jackd")
            .args(["--no-realtime", "-n", name, "-d", "dummy"])
            .args(["-r", &rate.hz().to_string(), "-p", &period.to_string()])
            .args(["-w", &wait_us.to_string()])
            .args(["-C", "8", "-P", "8"])
            .stdout(Stdio::from(file.try_clone().unwrap()))
            .stderr(Stdio::from(file))
            .spawn()
            .expect("jackd must be in the dev shell");
        let mut server = Self { child, log };
        // A client that connects before the server is ready can leave
        // jack2 in a state where later clients hang.
        wait_for("the private JACK server", || {
            let log = fs::read_to_string(&server.log).unwrap_or_default();
            assert!(
                server.child.try_wait().unwrap().is_none(),
                "jackd exited: {log}"
            );
            log.contains("JACK server starting").then_some(())
        });
        let device = wait_for("a JACK client connection", || {
            quanta_audio_io::enumerate_devices()
                .ok()
                .and_then(|devices| devices.into_iter().next())
        });
        (server, device.uid)
    }
}

impl Drop for Jackd {
    /// Stops the server with SIGTERM, so that it leaves JACK's server
    /// registry. A killed server keeps its registry slot, and JACK refuses
    /// a new server when all eight slots are taken.
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .arg(self.child.id().to_string())
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.log);
    }
}

/// A data directory that is removed at the end of the test.
pub struct DataRoot(pub PathBuf);

impl DataRoot {
    /// A new, empty directory name in the temporary directory.
    pub fn new() -> Self {
        Self(env::temp_dir().join(format!("lambda-host-data-{}", uuid::Uuid::now_v7())))
    }

    /// A host configuration on this directory.
    pub fn config(&self, calibration: Calibration) -> HostConfig {
        HostConfig {
            data: DataDir::At(self.0.clone()),
            calibration,
            ..HostConfig::default()
        }
    }
}

impl Drop for DataRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Polls `ready` until it gives a value. Panics after [`TIMEOUT`].
pub fn wait_for<T>(what: &str, ready: impl FnMut() -> Option<T>) -> T {
    wait_long(what, TIMEOUT, ready)
}

/// Polls `ready` until it gives a value. Panics after `timeout`.
pub fn wait_long<T>(what: &str, timeout: Duration, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Waits for the clock to run. On timeout, the panic names the clock error.
pub fn wait_for_clock(host: &Host) -> ClockInfo {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match host.status().clock {
            ClockStatus::Running(info) => return info,
            ClockStatus::Waiting { error, .. } => {
                assert!(Instant::now() < deadline, "the clock did not run: {error}");
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// A client link to the engine: in-process or remote.
pub trait Link {
    fn send(&self, message: ClientMessage);
    /// Waits for one message. `None` on timeout.
    fn recv_timeout(&self, timeout: Duration) -> Option<EngineMessage>;
}

impl Link for ClientHandle {
    fn send(&self, message: ClientMessage) {
        ClientHandle::send(self, message).unwrap();
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<EngineMessage> {
        ClientHandle::recv_timeout(self, timeout).unwrap()
    }
}

impl Link for RemoteLink {
    fn send(&self, message: ClientMessage) {
        RemoteLink::send(self, message).unwrap();
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<EngineMessage> {
        RemoteLink::recv_timeout(self, timeout).unwrap()
    }
}

/// A client that keeps the messages it has not looked at yet.
pub struct TestClient<L> {
    link: L,
    waiting: VecDeque<EngineMessage>,
    next: u32,
}

impl<L: Link> TestClient<L> {
    /// Says hello and checks the reply: an engine hello, then capabilities.
    pub fn hello(link: L) -> (Self, RunId) {
        let mut client = Self {
            link,
            waiting: VecDeque::new(),
            next: 0,
        };
        client.link.send(ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        }));
        let run = client.expect(|message| match message {
            EngineMessage::Hello(hello) => Some(hello.run),
            _ => None,
        });
        client.expect(|message| matches!(message, EngineMessage::Capabilities(_)).then_some(()));
        (client, run)
    }

    /// Waits for the first message that `pick` accepts. Other messages
    /// stay waiting.
    pub fn expect<T>(&mut self, mut pick: impl FnMut(&EngineMessage) -> Option<T>) -> T {
        if let Some(index) = self.waiting.iter().position(|m| pick(m).is_some()) {
            let message = self.waiting.remove(index).unwrap();
            return pick(&message).unwrap();
        }
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .link
                .recv_timeout(left)
                .expect("timed out waiting for an engine message");
            match pick(&message) {
                Some(value) => return value,
                None => self.waiting.push_back(message),
            }
        }
    }

    /// Sends a request and waits for its response.
    pub fn request(&mut self, request: Request) -> Response {
        let id = RequestId(self.next);
        self.next += 1;
        self.link.send(ClientMessage::Request(id, request));
        self.expect(|message| match message {
            EngineMessage::Response(to, response) if *to == id => Some((**response).clone()),
            _ => None,
        })
    }
}
