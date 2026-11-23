//! A test harness that plays the host: a scripted session with a driver,
//! in this process over pipes ([`Session::in_process`]) or as a program
//! ([`Session::spawn`]). A test sends the hello, `InControl` and sets, and
//! collects the devices and states that the driver sends.
//!
//! Times are driver time of the session's [`Clock`]: with
//! `Clock::scaled(10)`, the 2 s life of a set passes in 200 ms.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::clock::Clock;
use crate::driver::{Driver, serve};
use crate::frame::{Error, read_frame, write_message};
use crate::message::{
    DriverHello, DriverMessage, HostHello, HostMessage, Message, PROTOCOL, Set, SettingValue, Value,
};

/// How long [`Session::hello`] and [`Session::close`] wait, real time.
const REAL_WAIT: Duration = Duration::from_secs(5);

/// A message from the driver, with the driver time since the session
/// started.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    /// When it arrived, driver time since the session started.
    pub at: Duration,
    /// The message.
    pub message: DriverMessage,
}

enum Event {
    Message(Instant, DriverMessage),
    End(Error),
}

enum Runner {
    Thread(Option<JoinHandle<Result<(), Error>>>),
    Child(Child),
}

/// A session with one driver.
pub struct Session {
    input: Option<Box<dyn Write + Send>>,
    events: Receiver<Event>,
    clock: Clock,
    started: Instant,
    end: Option<Error>,
    runner: Runner,
    /// The number of the last set, as a host numbers them.
    seq: u64,
}

impl Session {
    /// Runs a driver in this process, on a thread of its own, over pipes.
    ///
    /// # Errors
    ///
    /// The pipes could not be made.
    pub fn in_process<D: Driver>(
        name: &str,
        version: &str,
        clock: Clock,
        make: impl FnOnce(&HostHello) -> Result<D, String> + Send + 'static,
    ) -> io::Result<Self> {
        let (driver_in, host_out) = io::pipe()?;
        let (host_in, driver_out) = io::pipe()?;
        let (name, version) = (name.to_owned(), version.to_owned());
        let thread = thread::spawn(move || serve(&name, &version, driver_in, driver_out, make));
        Ok(Self::start(
            Box::new(host_out),
            host_in,
            clock,
            Runner::Thread(Some(thread)),
        ))
    }

    /// Starts `command` as a driver process, with its standard input and
    /// output piped. Its error output stays the test's.
    ///
    /// # Errors
    ///
    /// The program did not start.
    pub fn spawn(command: &mut Command, clock: Clock) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("the driver has no pipes"));
        };
        Ok(Self::start(
            Box::new(stdin),
            stdout,
            clock,
            Runner::Child(child),
        ))
    }

    fn start(
        input: Box<dyn Write + Send>,
        mut output: impl Read + Send + 'static,
        clock: Clock,
        runner: Runner,
    ) -> Self {
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let event = match read_frame(&mut output).and_then(|b| DriverMessage::decode(&b)) {
                    Ok(Some(message)) => Event::Message(Instant::now(), message),
                    Ok(None) => continue,
                    Err(error) => Event::End(error),
                };
                let end = matches!(event, Event::End(_));
                if send.send(event).is_err() || end {
                    return;
                }
            }
        });
        Self {
            input: Some(input),
            events,
            clock,
            started: Instant::now(),
            end: None,
            runner,
            seq: 0,
        }
    }

    /// The clock of the session.
    pub const fn clock(&self) -> Clock {
        self.clock
    }

    /// The driver time since the session started.
    pub fn now(&self) -> Duration {
        self.clock.since(self.started)
    }

    /// Sends one message.
    ///
    /// # Errors
    ///
    /// The driver's input is closed ([`Error::End`]) or broke.
    pub fn send(&mut self, message: &HostMessage) -> Result<(), Error> {
        let input = self.input.as_mut().ok_or(Error::End)?;
        write_message(input, message)
    }

    /// Sends the host hello with `settings` and `state_dir`, protocol 1,
    /// and waits for the driver's hello.
    ///
    /// # Errors
    ///
    /// The send failed, or no driver hello came within 5 s of real time
    /// ([`Error::End`], or the error that ended the driver's output).
    pub fn hello(
        &mut self,
        settings: &[(&str, &str)],
        state_dir: &Path,
    ) -> Result<DriverHello, Error> {
        let settings = (settings.iter())
            .map(|(key, value)| SettingValue {
                key: (*key).to_owned(),
                value: (*value).to_owned(),
            })
            .collect();
        self.send(&HostMessage::Hello(HostHello {
            protocols: vec![PROTOCOL],
            settings,
            state_dir: state_dir.to_string_lossy().into_owned(),
        }))?;
        let wait = REAL_WAIT * self.clock.scale();
        match self.next_where(wait, |m| matches!(m, DriverMessage::Hello(_))) {
            Some(Received {
                message: DriverMessage::Hello(hello),
                ..
            }) => Ok(hello),
            _ => Err(self.end.take().unwrap_or(Error::End)),
        }
    }

    /// Sends `InControl`.
    ///
    /// # Errors
    ///
    /// As [`Session::send`].
    pub fn in_control(&mut self, on: bool) -> Result<(), Error> {
        self.send(&HostMessage::InControl(on))
    }

    /// Sends one set with the next number, as a host does (from 1), and
    /// returns the number.
    ///
    /// # Errors
    ///
    /// As [`Session::send`].
    pub fn set(&mut self, device: &str, input: u16, value: Value) -> Result<u64, Error> {
        self.seq += 1;
        self.send(&HostMessage::Set(Set {
            device: device.to_owned(),
            input,
            value,
            seq: Some(self.seq),
        }))?;
        Ok(self.seq)
    }

    /// The next message within `timeout` of driver time. `None`: none
    /// came, or the driver's output ended ([`Session::end`]).
    pub fn next(&mut self, timeout: Duration) -> Option<Received> {
        self.next_where(timeout, |_| true)
    }

    /// The next message within `timeout` for which `wanted` is true. The
    /// messages before it are dropped.
    pub fn next_where(
        &mut self,
        timeout: Duration,
        mut wanted: impl FnMut(&DriverMessage) -> bool,
    ) -> Option<Received> {
        let deadline = Instant::now() + self.clock.real(timeout);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(Event::Message(at, message)) => {
                    if wanted(&message) {
                        let at = at.saturating_duration_since(self.started) * self.clock.scale();
                        return Some(Received { at, message });
                    }
                }
                Ok(Event::End(error)) => {
                    self.end.get_or_insert(error);
                    return None;
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Every message that arrives within `during` of driver time. It waits
    /// all of `during`, also when the driver's output ends.
    pub fn collect(&mut self, during: Duration) -> Vec<Received> {
        let deadline = Instant::now() + self.clock.real(during);
        let mut received = Vec::new();
        while Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next(left * self.clock.scale()) {
                Some(message) => received.push(message),
                None if self.end.is_some() => thread::sleep(left),
                None => {}
            }
        }
        received
    }

    /// The error that ended the driver's output: [`Error::End`] when it
    /// closed. `None` while it is open.
    pub const fn end(&self) -> Option<&Error> {
        self.end.as_ref()
    }

    /// Closes the driver's input and waits for the driver to end: a thread
    /// with no limit, a process at most 5 s of real time (then it is
    /// killed).
    ///
    /// # Errors
    ///
    /// What the driver's `serve` returned, an I/O error of the wait, or
    /// [`Error::Invalid`] for a process that failed or had to be killed.
    pub fn close(mut self) -> Result<(), Error> {
        self.input = None;
        match &mut self.runner {
            Runner::Thread(thread) => match thread.take().map(JoinHandle::join) {
                Some(Ok(result)) => result,
                Some(Err(_)) => Err(Error::Invalid("the driver thread panicked".into())),
                None => Ok(()),
            },
            Runner::Child(child) => {
                let deadline = Instant::now() + REAL_WAIT;
                loop {
                    if let Some(status) = child.try_wait()? {
                        return if status.success() {
                            Ok(())
                        } else {
                            Err(Error::Invalid(format!("the driver ended with {status}")))
                        };
                    }
                    if Instant::now() > deadline {
                        child.kill()?;
                        child.wait()?;
                        return Err(Error::Invalid("the driver did not end".into()));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

impl Drop for Session {
    /// A process that still runs is killed, also when a test fails.
    fn drop(&mut self) {
        if let Runner::Child(child) = &mut self.runner
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
