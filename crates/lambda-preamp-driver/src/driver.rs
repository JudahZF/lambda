//! The driver side: the [`Driver`] trait that an author implements, and
//! [`run`], which serves the host over standard input and output.
//!
//! The crate owns the order of reads and writes, the checks before a write
//! and every message. The author's code only finds boxes, reads inputs and
//! writes one value. What the crate enforces (plan section 03):
//!
//! - The host's hello must list this crate's protocol number. If it does
//!   not, the driver answers with its own hello, says why on its error
//!   output and exits with a failure, before it makes the driver: it
//!   writes to no box.
//! - Standard input is read on a thread of its own. That thread applies
//!   each message to the shared inbox at the moment that it decodes it,
//!   under one lock: the role, the void of an `InControl`, a new set (with
//!   its arrival time) and the replacement of an older one. The check just
//!   before a write (in control, not voided, not replaced, not expired) and
//!   the write itself are made under that same lock, so no decoded message
//!   can be missed. The limit that remains: a message that is still in the
//!   pipe (sent by the host, not yet read) is not seen.
//! - No write before the first `InControl` that is true. Each `InControl`,
//!   also a repeated one, voids every set that is not written yet.
//! - A newer set for the same input and kind of value replaces one that
//!   waits. A set that is not written is void 2 s after it arrived.
//! - The sets of one input go one after the other. After a write, the next
//!   write for that input starts only after a read that shows the written
//!   value, or after more than the box's longest mute from the write.
//! - After the driver starts, no write to a box until more than the box's
//!   longest mute has passed.
//! - Each write comes after a read of the input, made just before it.
//! - Each input state carries `done`: every set for the input with a
//!   number up to it is over (written and shown by a read, or its turn
//!   timed out, or dropped). It is taken at the same moment as the read.
//! - A device message when a box is found or changes; a state of each
//!   input within 1 s of its announcement and then about every second;
//!   a state at once after a write; "does not answer" when a read fails;
//!   the empty state about every second while the driver knows no box.
//!   The periodic reads use [`Driver::read_all`] when the driver has it.
//!
//! What the author must still do right:
//!
//! - [`Driver::read`] and [`Driver::read_all`] read the box. They never
//!   answer from the driver's own copy of a set or from the echo of a
//!   write.
//! - For a box that writes a whole record, [`Driver::write`] sends
//!   `read.with(value)`: every other field as the read just before gave it.
//! - A device ID comes from the hardware and does not change when the box
//!   is renamed. A boot number comes from the box, or there is none.
//! - [`Found::longest_mute`] is longer than any mute of the box.
//! - A read or write returns in well under a second, so that each input
//!   gets a state at least every 5 s.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::clock::Clock;
use crate::frame::{Error, read_frame, write_message};
use crate::message::{
    Device, DriverHello, DriverMessage, HostHello, HostMessage, InputState, MAX_DEVICES, Message,
    PROTOCOL, Set, State, Value, Values,
};

/// How long a set that is not written stays valid, from its arrival.
pub const SET_LIFE: Duration = Duration::from_secs(2);
/// How often the crate reads each input and asks for the boxes.
pub const POLL_EVERY: Duration = Duration::from_secs(1);
/// The time that the crate adds to a box's longest mute before it counts
/// the mute as over.
pub const MUTE_MARGIN: Duration = Duration::from_millis(250);
/// The longest wait of the loop, also between two reads of an input whose
/// write the crate waits to see.
const TICK: Duration = Duration::from_millis(100);

/// A box that the driver finds.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The box, its inputs and their offers, as the host gets it.
    pub device: Device,
    /// Longer than the longest mute of the box after a write (a DT: the 2 s
    /// of a 48 V change). The crate holds an input's next write, and every
    /// write after a start, until more than this has passed.
    pub longest_mute: Duration,
}

/// A driver for one family of boxes. [`run`] calls it from one thread.
pub trait Driver {
    /// Every box that the driver finds now. The crate asks about once a
    /// second. A box that was found once stays known: when it is no longer
    /// here, its reads fail and its inputs read "does not answer".
    fn devices(&mut self) -> Vec<Found>;

    /// Reads one input of a box, from the box.
    ///
    /// # Errors
    ///
    /// The box does not answer, with the reason for the log.
    fn read(&mut self, device: &str, input: u16) -> Result<Values, String>;

    /// Reads every input of a box in one call, from the box, for a box
    /// that answers one request with all its inputs (a DT's "get all").
    /// `None`: the driver cannot; the crate reads each input with
    /// [`Driver::read`]. An input that the answer leaves out is read with
    /// [`Driver::read`]. The crate uses it for the periodic reads.
    ///
    /// # Errors
    ///
    /// `Some(Err)`: the box does not answer, with the reason for the log.
    fn read_all(&mut self, device: &str) -> Option<Result<Vec<(u16, Values)>, String>> {
        let _ = device;
        None
    }

    /// Writes one value of an input. `read` is what [`Driver::read`] gave
    /// for this input just before. A box that writes a whole record sends
    /// `read.with(value)`. The crate does not retry: the host does.
    ///
    /// # Errors
    ///
    /// The write did not reach the box, with the reason for the log.
    fn write(
        &mut self,
        device: &str,
        input: u16,
        value: Value,
        read: &Values,
    ) -> Result<(), String>;

    /// The boot number of a box, read from the box. `None`: the box has
    /// none, and the host never switches phantom power again by itself.
    fn boot(&mut self, device: &str) -> Option<u64> {
        let _ = device;
        None
    }

    /// The clock of the driver. The crate asks once, after the driver is
    /// made. Real time unless a test makes it faster.
    fn clock(&self) -> Clock {
        Clock::REAL
    }
}

/// Serves the host over standard input and output until the input closes.
/// `make` gets the host hello (the settings and the state directory) and
/// makes the driver. Errors go to standard error.
pub fn run<D: Driver>(
    name: &str,
    version: &str,
    make: impl FnOnce(&HostHello) -> Result<D, String>,
) -> ExitCode {
    match serve(name, version, io::stdin(), io::stdout(), make) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{name}: {error}");
            ExitCode::FAILURE
        }
    }
}

/// [`run`] over any input and output: the harness uses it with pipes.
///
/// # Errors
///
/// The input broke ([`Error::TooLong`], [`Error::NotCbor`], [`Error::Io`]),
/// the output failed, the host's hello does not list this crate's protocol
/// ([`Error::Protocol`], after the driver's hello), or `make` failed
/// ([`Error::Start`] with its text). The input closing is no error.
pub fn serve<D: Driver>(
    name: &str,
    version: &str,
    input: impl Read + Send + 'static,
    mut output: impl Write,
    make: impl FnOnce(&HostHello) -> Result<D, String>,
) -> Result<(), Error> {
    let shared = Arc::new(Shared::default());
    let reader = Arc::clone(&shared);
    thread::spawn(move || read_input(input, &reader));
    let hello = {
        let mut inbox = lock(&shared.inbox);
        loop {
            if let Some(hello) = inbox.hello.take() {
                break hello;
            }
            if let Some(closed) = inbox.closed.take() {
                return closed;
            }
            inbox = (shared.wake.wait(inbox)).unwrap_or_else(PoisonError::into_inner);
        }
    };
    let reply = DriverMessage::Hello(DriverHello {
        protocol: PROTOCOL,
        name: name.to_owned(),
        version: version.to_owned(),
    });
    write_message(&mut output, &reply)?;
    if !hello.protocols.contains(&PROTOCOL) {
        return Err(Error::Protocol(hello.protocols));
    }
    let driver = make(&hello).map_err(Error::Start)?;
    let clock = driver.clock();
    Core {
        driver,
        output,
        shared,
        clock,
        started: Instant::now(),
        known: Vec::new(),
        found_at: None,
        empty_at: None,
        reads: Vec::new(),
    }
    .serve()
}

/// A set that waits.
struct Waiting {
    /// The order of arrival, the crate's own.
    order: u64,
    arrived: Instant,
    set: Set,
}

/// What the input thread hands to the serving thread, under one lock.
#[derive(Default)]
struct Inbox {
    /// The first host hello, until the serving thread takes it.
    hello: Option<HostHello>,
    in_control: bool,
    /// Sets that wait, in the order of arrival.
    waiting: Vec<Waiting>,
    next_order: u64,
    /// The highest set number that arrived for each input.
    received: HashMap<(String, u16), u64>,
    /// Inputs whose waiting sets were voided by `InControl`, so they are
    /// read again promptly to report the new `done`.
    voided: Vec<(String, u16)>,
    /// Set when the input closed (`Ok`) or broke.
    closed: Option<Result<(), Error>>,
    /// True when something arrived since the serving thread last looked.
    news: bool,
}

/// Snapshot of an input's `received` and lowest waiting set number taken
/// before a hardware read, so `done` is never newer than the sample.
#[derive(Clone, Copy, Debug, Default)]
struct DoneBefore {
    received: u64,
    waiting_min: Option<u64>,
}

impl DoneBefore {
    fn done(self, open: Option<u64>) -> u64 {
        match self.waiting_min.into_iter().chain(open).min() {
            Some(lowest) => self.received.min(lowest.saturating_sub(1)),
            None => self.received,
        }
    }
}

impl Inbox {
    /// Applies one message, at the moment that it is decoded.
    fn apply(&mut self, arrived: Instant, message: HostMessage) {
        match message {
            HostMessage::Hello(hello) => {
                self.hello.get_or_insert(hello);
            }
            HostMessage::InControl(on) => {
                self.in_control = on;
                for waiting in self.waiting.drain(..) {
                    let key = (waiting.set.device, waiting.set.input);
                    if !self.voided.contains(&key) {
                        self.voided.push(key);
                    }
                }
            }
            HostMessage::Set(set) => {
                if let Some(seq) = set.seq {
                    let newest = (self.received)
                        .entry((set.device.clone(), set.input))
                        .or_default();
                    *newest = (*newest).max(seq);
                }
                self.waiting.retain(|old| {
                    !(old.set.device == set.device
                        && old.set.input == set.input
                        && old.set.value.same_kind(set.value))
                });
                self.waiting.push(Waiting {
                    order: self.next_order,
                    arrived,
                    set,
                });
                self.next_order += 1;
            }
        }
        self.news = true;
    }

    /// Snapshot of `received` and lowest waiting set number for one input
    /// before its hardware read starts.
    fn done_before(&self, device: &str, input: u16) -> DoneBefore {
        let received = (self.received)
            .get(&(device.to_owned(), input))
            .copied()
            .unwrap_or(0);
        let waiting_min = (self.waiting.iter())
            .filter(|w| w.set.device == device && w.set.input == input)
            .filter_map(|w| w.set.seq)
            .min();
        DoneBefore {
            received,
            waiting_min,
        }
    }
}

/// The inbox and the wake-up of the serving thread.
#[derive(Default)]
struct Shared {
    inbox: Mutex<Inbox>,
    wake: Condvar,
}

fn lock(inbox: &Mutex<Inbox>) -> MutexGuard<'_, Inbox> {
    inbox.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads the host's messages and decodes and applies each under the inbox
/// lock, so no decoded cancellation can pause outside the writer's check.
fn read_input(mut input: impl Read, shared: &Shared) {
    loop {
        let closed = match read_frame(&mut input) {
            Ok(bytes) => {
                let mut inbox = lock(&shared.inbox);
                match HostMessage::decode(&bytes) {
                    Ok(Some(message)) => {
                        inbox.apply(Instant::now(), message);
                        drop(inbox);
                        shared.wake.notify_one();
                        continue;
                    }
                    Ok(None) => continue,
                    Err(Error::Invalid(why)) => {
                        drop(inbox);
                        eprintln!("a host message is dropped: {why}");
                        continue;
                    }
                    Err(error) => {
                        inbox.closed.get_or_insert(Err(error));
                        inbox.news = true;
                        drop(inbox);
                        shared.wake.notify_one();
                        return;
                    }
                }
            }
            Err(Error::End) => Ok(()),
            Err(error) => Err(error),
        };
        let mut inbox = lock(&shared.inbox);
        inbox.closed.get_or_insert(closed);
        inbox.news = true;
        drop(inbox);
        shared.wake.notify_one();
        return;
    }
}

/// A write whose value no read has shown yet.
struct Turn {
    value: Value,
    seq: Option<u64>,
    at: Instant,
}

/// One input of a known box.
struct Track {
    number: u16,
    read_at: Option<Instant>,
    turn: Option<Turn>,
}

/// A box that the driver announced.
struct Known {
    device: Device,
    longest_mute: Duration,
    tracks: Vec<Track>,
}

struct Core<D, W> {
    driver: D,
    output: W,
    shared: Arc<Shared>,
    clock: Clock,
    started: Instant,
    known: Vec<Known>,
    found_at: Option<Instant>,
    empty_at: Option<Instant>,
    /// The reads of this pass: box index and state, for the state messages.
    reads: Vec<(usize, InputState)>,
}

impl<D: Driver, W: Write> Core<D, W> {
    fn serve(mut self) -> Result<(), Error> {
        loop {
            {
                let shared = Arc::clone(&self.shared);
                let mut inbox = lock(&shared.inbox);
                if !inbox.news {
                    inbox = (shared.wake.wait_timeout(inbox, self.clock.real(TICK)))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                inbox.news = false;
                if let Some(closed) = inbox.closed.take() {
                    return closed;
                }
            }
            self.pass()?;
        }
    }

    fn track(&self, device: &str, input: u16) -> Option<(usize, usize)> {
        let index = self.known.iter().position(|k| k.device.id == device)?;
        let track = (self.known[index].tracks.iter()).position(|t| t.number == input)?;
        Some((index, track))
    }

    fn pass(&mut self) -> Result<(), Error> {
        let clock = self.clock;
        if self.found_at.is_none_or(|at| clock.since(at) >= POLL_EVERY) {
            self.found_at = Some(Instant::now());
            self.find()?;
        }
        self.expire();
        self.write_waiting();
        self.poll();
        self.send_reads()?;
        if self.known.is_empty() && self.empty_at.is_none_or(|at| clock.since(at) >= POLL_EVERY) {
            self.empty_at = Some(Instant::now());
            write_message(&mut self.output, &DriverMessage::State(State::EMPTY))?;
        }
        Ok(())
    }

    /// Drops each set that is 2 s old or names no known input. The inputs
    /// of an expired set are read again at once, so that the host learns
    /// from `done` that it was dropped.
    fn expire(&mut self) {
        let clock = self.clock;
        let shared = Arc::clone(&self.shared);
        let mut inbox = lock(&shared.inbox);
        let mut dropped = Vec::new();
        inbox.waiting.retain(|waiting| {
            let track = self.track(&waiting.set.device, waiting.set.input);
            let keep = track.is_some() && clock.since(waiting.arrived) < SET_LIFE;
            match track {
                None => eprintln!(
                    "a set for {} input {} is dropped: no such input",
                    waiting.set.device, waiting.set.input
                ),
                Some(at) if !keep => dropped.push(at),
                Some(_) => {}
            }
            keep
        });
        let voided: Vec<_> = std::mem::take(&mut inbox.voided);
        drop(inbox);
        for (device, input) in voided {
            if let Some((box_index, track)) = self.track(&device, input) {
                self.known[box_index].tracks[track].read_at = None;
            }
        }
        for (box_index, track) in dropped {
            self.known[box_index].tracks[track].read_at = None;
        }
    }

    /// Asks for the boxes and announces each new or changed one.
    fn find(&mut self) -> Result<(), Error> {
        for found in self.driver.devices() {
            if let Err(why) = found.device.check() {
                eprintln!("box {:?} is left out: {why}", found.device.id);
                continue;
            }
            let index = match self
                .known
                .iter()
                .position(|k| k.device.id == found.device.id)
            {
                Some(index) if self.known[index].device == found.device => {
                    self.known[index].longest_mute = found.longest_mute;
                    continue;
                }
                Some(index) => index,
                None if self.known.len() >= MAX_DEVICES => {
                    eprintln!("box {:?} is left out: too many boxes", found.device.id);
                    continue;
                }
                None => {
                    self.known.push(Known {
                        device: found.device.clone(),
                        longest_mute: found.longest_mute,
                        tracks: Vec::new(),
                    });
                    self.known.len() - 1
                }
            };
            write_message(
                &mut self.output,
                &DriverMessage::Device(found.device.clone()),
            )?;
            let known = &mut self.known[index];
            let mut old = std::mem::take(&mut known.tracks);
            known.tracks = (found.device.inputs.iter())
                .map(
                    |input| match old.iter().position(|t| t.number == input.number) {
                        Some(at) => old.swap_remove(at),
                        None => Track {
                            number: input.number,
                            read_at: None,
                            turn: None,
                        },
                    },
                )
                .collect();
            known.device = found.device;
            known.longest_mute = found.longest_mute;
        }
        Ok(())
    }

    /// Writes the oldest waiting set of each input whose turn is free.
    fn write_waiting(&mut self) {
        let mut done = Vec::new();
        while let Some(order) = self.next_write(&done) {
            done.push(order);
            self.write_one(order);
        }
    }

    /// Ends the turn of `track` if the box's longest mute has passed since
    /// its write; the input is then read again at once.
    fn end_late_turn(&mut self, box_index: usize, track: usize) {
        let clock = self.clock;
        let known = &mut self.known[box_index];
        let mute = known.longest_mute + MUTE_MARGIN;
        let t = &mut known.tracks[track];
        if t.turn
            .as_ref()
            .is_some_and(|turn| clock.since(turn.at) > mute)
        {
            t.turn = None;
            t.read_at = None;
        }
    }

    /// The oldest waiting set, not in `done`, of an input that may write
    /// now.
    fn next_write(&mut self, done: &[u64]) -> Option<u64> {
        let clock = self.clock;
        let candidates: Vec<(u64, String, u16)> = {
            let inbox = lock(&self.shared.inbox);
            if !inbox.in_control {
                return None;
            }
            (inbox.waiting.iter())
                .filter(|w| !done.contains(&w.order))
                .map(|w| (w.order, w.set.device.clone(), w.set.input))
                .collect()
        };
        let mut tried: Vec<(usize, usize)> = Vec::new();
        for (order, device, input) in candidates {
            let Some((box_index, track)) = self.track(&device, input) else {
                continue;
            };
            if tried.contains(&(box_index, track)) {
                continue;
            }
            tried.push((box_index, track));
            let mute = self.known[box_index].longest_mute + MUTE_MARGIN;
            if clock.since(self.started) <= mute {
                continue;
            }
            self.end_late_turn(box_index, track);
            if self.known[box_index].tracks[track].turn.is_none() {
                return Some(order);
            }
        }
        None
    }

    /// Reads the input of the set `order`, makes the check, and writes.
    /// The check and the write hold the inbox lock, so every message that
    /// the input thread decoded before the write is in the check.
    fn write_one(&mut self, order: u64) {
        let set = {
            let inbox = lock(&self.shared.inbox);
            let Some(waiting) = inbox.waiting.iter().find(|w| w.order == order) else {
                return;
            };
            waiting.set.clone()
        };
        let Some((box_index, track)) = self.track(&set.device, set.input) else {
            return;
        };
        let Some(read) = self.read(box_index, track) else {
            return;
        };
        let clock = self.clock;
        let shared = Arc::clone(&self.shared);
        let mut inbox = lock(&shared.inbox);
        let valid = inbox.in_control
            && inbox.closed.is_none()
            && (inbox.waiting.iter())
                .any(|w| w.order == order && clock.since(w.arrived) < SET_LIFE);
        if !valid {
            return;
        }
        inbox.waiting.retain(|w| w.order != order);
        let written = self.driver.write(&set.device, set.input, set.value, &read);
        drop(inbox);
        match written {
            Ok(()) => {
                self.known[box_index].tracks[track].turn = Some(Turn {
                    value: set.value,
                    seq: set.seq,
                    at: Instant::now(),
                });
                self.read(box_index, track);
            }
            Err(why) => eprintln!(
                "a write to {} input {} failed: {why}",
                set.device, set.input
            ),
        }
    }

    /// Reads every input that is due: never read, read more than
    /// [`POLL_EVERY`] ago, or waiting to show a write. A box with
    /// [`Driver::read_all`] is read in one call. A turn ends after the
    /// box's longest mute also when no read shows its value.
    fn poll(&mut self) {
        let clock = self.clock;
        for box_index in 0..self.known.len() {
            let mut due = Vec::new();
            for track in 0..self.known[box_index].tracks.len() {
                self.end_late_turn(box_index, track);
                let t = &self.known[box_index].tracks[track];
                let read = (self.reads.iter())
                    .any(|(index, state)| *index == box_index && state.input == t.number);
                if !read
                    && (t.turn.is_some()
                        || t.read_at.is_none_or(|at| clock.since(at) >= POLL_EVERY))
                {
                    due.push(track);
                }
            }
            if due.is_empty() {
                continue;
            }
            let id = self.known[box_index].device.id.clone();
            let before: Vec<DoneBefore> = {
                let inbox = lock(&self.shared.inbox);
                (self.known[box_index].tracks.iter())
                    .map(|t| inbox.done_before(&id, t.number))
                    .collect()
            };
            match self.driver.read_all(&id) {
                None => {
                    for track in due {
                        self.read(box_index, track);
                    }
                }
                Some(Ok(answer)) => {
                    for (track, &done_before) in before.iter().enumerate() {
                        let number = self.known[box_index].tracks[track].number;
                        match answer.iter().find(|(input, _)| *input == number) {
                            Some(&(_, values)) => {
                                self.took(box_index, track, Some(values), done_before);
                            }
                            None if due.contains(&track) => {
                                self.read(box_index, track);
                            }
                            None => {}
                        }
                    }
                }
                Some(Err(why)) => {
                    eprintln!("{id} does not answer: {why}");
                    for (track, &done_before) in before.iter().enumerate() {
                        self.took(box_index, track, None, done_before);
                    }
                }
            }
        }
    }

    /// Reads one input with [`Driver::read`] and takes the result.
    fn read(&mut self, box_index: usize, track: usize) -> Option<Values> {
        let known = &self.known[box_index];
        let number = known.tracks[track].number;
        let before = lock(&self.shared.inbox).done_before(&known.device.id, number);
        let values = match self.driver.read(&known.device.id, number) {
            Ok(values) => Some(values),
            Err(why) => {
                eprintln!("{} input {number} does not answer: {why}", known.device.id);
                None
            }
        };
        self.took(box_index, track, values, before);
        values
    }

    /// Takes one read of an input: ends the turn of a write that it shows,
    /// and notes the state for this pass with `done` taken from `before`
    /// (snapshotted before the hardware read started).
    fn took(&mut self, box_index: usize, track: usize, values: Option<Values>, before: DoneBefore) {
        let known = &mut self.known[box_index];
        let t = &mut known.tracks[track];
        t.read_at = Some(Instant::now());
        if let (Some(turn), Some(values)) = (&t.turn, values)
            && values.show(turn.value)
        {
            t.turn = None;
        }
        let number = t.number;
        let open = t.turn.as_ref().and_then(|turn| turn.seq);
        let done = before.done(open);
        self.reads
            .retain(|(index, state)| !(*index == box_index && state.input == number));
        self.reads.push((
            box_index,
            InputState {
                input: number,
                values,
                done: Some(done),
            },
        ));
    }

    /// Sends the reads of this pass: one state for each box.
    fn send_reads(&mut self) -> Result<(), Error> {
        let mut reads = std::mem::take(&mut self.reads);
        reads.sort_by_key(|(index, state)| (*index, state.input));
        for (index, known) in self.known.iter().enumerate() {
            let inputs: Vec<InputState> = (reads.iter())
                .filter(|(at, _)| *at == index)
                .map(|(_, state)| state.clone())
                .collect();
            if inputs.is_empty() {
                continue;
            }
            let state = State {
                device: Some(known.device.id.clone()),
                inputs,
                boot: self.driver.boot(&known.device.id),
            };
            write_message(&mut self.output, &DriverMessage::State(state))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Input, Offer};

    /// A driver whose read before a write lets the input thread decode a
    /// message: it applies `during_read` to the inbox as the input thread
    /// does, with no wake-up and no event.
    struct Racing {
        shared: Arc<Shared>,
        during_read: Option<HostMessage>,
        writes: Vec<Value>,
    }

    impl Driver for Racing {
        fn devices(&mut self) -> Vec<Found> {
            let offer = Offer {
                gain: Vec::new(),
                pad: true,
                phantom: true,
                high_pass: None,
                pad_settle_ms: 0,
            };
            vec![Found {
                device: Device {
                    id: "BOX".into(),
                    name: "Box".into(),
                    inputs: vec![Input {
                        number: 0,
                        name: "In 1".into(),
                        offer,
                        route: None,
                    }],
                },
                longest_mute: Duration::ZERO,
            }]
        }

        fn read(&mut self, _device: &str, _input: u16) -> Result<Values, String> {
            if let Some(message) = self.during_read.take() {
                lock(&self.shared.inbox).apply(Instant::now(), message);
            }
            Ok(Values {
                gain_db: 0.0,
                pad: false,
                phantom: false,
                high_pass_hz: None,
            })
        }

        fn write(&mut self, _: &str, _: u16, value: Value, _: &Values) -> Result<(), String> {
            self.writes.push(value);
            Ok(())
        }
    }

    fn phantom(on: bool, seq: u64) -> HostMessage {
        HostMessage::Set(Set {
            device: "BOX".into(),
            input: 0,
            value: Value::Phantom(on),
            seq: Some(seq),
        })
    }

    /// The writes of a core in control with "48 V on" waiting, when the
    /// input thread decodes `during_read` while the driver reads before
    /// the write.
    fn writes_with(during_read: HostMessage) -> Vec<Value> {
        let shared = Arc::new(Shared::default());
        let mut inbox = lock(&shared.inbox);
        inbox.apply(Instant::now(), HostMessage::InControl(true));
        inbox.apply(Instant::now(), phantom(true, 1));
        drop(inbox);
        let mut core = Core {
            driver: Racing {
                shared: Arc::clone(&shared),
                during_read: Some(during_read),
                writes: Vec::new(),
            },
            output: Vec::new(),
            shared,
            clock: Clock::REAL,
            started: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
            known: Vec::new(),
            found_at: None,
            empty_at: None,
            reads: Vec::new(),
        };
        core.find().unwrap();
        core.write_waiting();
        core.driver.writes
    }

    /// Review finding 5: the check before a write sees every message that
    /// the input thread decoded before it, also one whose wake-up has not
    /// reached the serving thread. An `InControl` false decoded during the
    /// read stops the write of the waiting 48 V on; a newer 48 V off
    /// decoded then replaces it, and only the off is written.
    #[test]
    fn a_message_decoded_during_the_read_is_in_the_check() {
        assert_eq!(writes_with(HostMessage::InControl(false)), []);
        assert_eq!(writes_with(phantom(false, 2)), [Value::Phantom(false)]);
    }
}
