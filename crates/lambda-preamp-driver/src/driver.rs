//! The driver side: the [`Driver`] trait that an author implements, and
//! [`run`], which serves the host over standard input and output.
//!
//! The crate owns the order of reads and writes, the checks before a write
//! and every message. The author's code only finds boxes, reads an input
//! and writes one value. What the crate enforces (plan section 03):
//!
//! - Standard input is read on a thread of its own, and each set is
//!   stamped there when it arrives, so a busy driver cannot make an old set
//!   look new.
//! - No write before the first `InControl` that is true. Each `InControl`,
//!   also a repeated one, voids every set that is not written yet.
//! - A newer set for the same input and kind of value replaces one that
//!   waits. A set that is not written is void 2 s after it arrived.
//! - The sets of one input go one after the other. After a write, the next
//!   write for that input starts only after a read that shows the written
//!   value, or after more than the box's longest mute from the write.
//! - After the driver starts, no write to a box until more than the box's
//!   longest mute has passed.
//! - Each write comes after a read of the input, and the one check just
//!   before the write (in control, not voided, not expired) is made after
//!   that read, with every message that arrived during it.
//! - A device message when a box is found or changes; a state of each
//!   input within 1 s of its announcement and then about every second;
//!   a state at once after a write; "does not answer" when a read fails;
//!   the empty state about every second while the driver knows no box.
//!
//! What the author must still do right:
//!
//! - [`Driver::read`] reads the box. It never answers from the driver's
//!   own copy of a set or from the echo of a write.
//! - For a box that writes a whole record, [`Driver::write`] sends
//!   `read.with(value)`: every other field as the read just before gave it.
//! - A device ID comes from the hardware and does not change when the box
//!   is renamed. A boot number comes from the box, or there is none.
//! - [`Found::longest_mute`] is longer than any mute of the box.
//! - A read or write returns in well under a second, so that each input
//!   gets a state at least every 5 s.

use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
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
/// the output failed, or `make` failed ([`Error::Invalid`] with its text).
/// The input closing is no error.
pub fn serve<D: Driver>(
    name: &str,
    version: &str,
    input: impl Read + Send + 'static,
    mut output: impl Write,
    make: impl FnOnce(&HostHello) -> Result<D, String>,
) -> Result<(), Error> {
    let (send, events) = mpsc::channel();
    thread::spawn(move || read_input(input, &send));
    let hello = loop {
        match events.recv() {
            Ok(Event::Message(_, HostMessage::Hello(hello))) => break hello,
            Ok(Event::Message(..)) => {}
            Ok(Event::Closed(None)) | Err(_) => return Ok(()),
            Ok(Event::Closed(Some(error))) => return Err(error),
        }
    };
    let reply = DriverMessage::Hello(DriverHello {
        protocol: PROTOCOL,
        name: name.to_owned(),
        version: version.to_owned(),
    });
    write_message(&mut output, &reply)?;
    let driver = make(&hello).map_err(Error::Invalid)?;
    let clock = driver.clock();
    Core {
        driver,
        output,
        events,
        clock,
        started: Instant::now(),
        in_control: false,
        waiting: Vec::new(),
        next_seq: 0,
        known: Vec::new(),
        found_at: None,
        empty_at: None,
        reads: Vec::new(),
        closed: None,
    }
    .serve()
}

/// What the input thread hands to the loop.
enum Event {
    /// A message, stamped when it arrived.
    Message(Instant, HostMessage),
    /// The input closed (`None`) or broke.
    Closed(Option<Error>),
}

fn read_input(mut input: impl Read, send: &mpsc::Sender<Event>) {
    loop {
        let event = match read_frame(&mut input) {
            Ok(bytes) => match HostMessage::decode(&bytes) {
                Ok(Some(message)) => Event::Message(Instant::now(), message),
                Ok(None) => continue,
                Err(Error::Invalid(why)) => {
                    eprintln!("a host message is dropped: {why}");
                    continue;
                }
                Err(error) => Event::Closed(Some(error)),
            },
            Err(Error::End) => Event::Closed(None),
            Err(error) => Event::Closed(Some(error)),
        };
        let closed = matches!(event, Event::Closed(_));
        if send.send(event).is_err() || closed {
            return;
        }
    }
}

/// A set that waits.
struct Waiting {
    seq: u64,
    arrived: Instant,
    set: Set,
}

/// A write whose value no read has shown yet.
struct Turn {
    value: Value,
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
    events: Receiver<Event>,
    clock: Clock,
    started: Instant,
    in_control: bool,
    /// Sets that wait, in the order of arrival.
    waiting: Vec<Waiting>,
    next_seq: u64,
    known: Vec<Known>,
    found_at: Option<Instant>,
    empty_at: Option<Instant>,
    /// The reads of this pass: box index and state, for the state messages.
    reads: Vec<(usize, InputState)>,
    /// Set when the input closed (`Ok`) or broke.
    closed: Option<Result<(), Error>>,
}

impl<D: Driver, W: Write> Core<D, W> {
    fn serve(mut self) -> Result<(), Error> {
        loop {
            match self.events.recv_timeout(self.clock.real(TICK)) {
                Ok(event) => self.apply(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.closed = Some(Ok(())),
            }
            self.drain();
            if let Some(closed) = self.closed.take() {
                return closed;
            }
            self.pass()?;
        }
    }

    /// Applies every event that has arrived.
    fn drain(&mut self) {
        loop {
            match self.events.try_recv() {
                Ok(event) => self.apply(event),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.closed.get_or_insert(Ok(()));
                    return;
                }
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Message(_, HostMessage::Hello(_)) => {}
            Event::Message(_, HostMessage::InControl(on)) => {
                self.in_control = on;
                self.waiting.clear();
            }
            Event::Message(arrived, HostMessage::Set(set)) => {
                if self.track(&set.device, set.input).is_none() {
                    eprintln!(
                        "a set for {} input {} is dropped: no such input",
                        set.device, set.input
                    );
                    return;
                }
                self.waiting.retain(|old| {
                    !(old.set.device == set.device
                        && old.set.input == set.input
                        && old.set.value.same_kind(set.value))
                });
                self.waiting.push(Waiting {
                    seq: self.next_seq,
                    arrived,
                    set,
                });
                self.next_seq += 1;
            }
            Event::Closed(error) => {
                self.closed.get_or_insert(error.map_or(Ok(()), Err));
            }
        }
    }

    fn track(&self, device: &str, input: u16) -> Option<(usize, usize)> {
        let index = self.known.iter().position(|k| k.device.id == device)?;
        let track = (self.known[index].tracks.iter()).position(|t| t.number == input)?;
        Some((index, track))
    }

    fn pass(&mut self) -> Result<(), Error> {
        let clock = self.clock;
        self.waiting
            .retain(|waiting| clock.since(waiting.arrived) < SET_LIFE);
        if self.found_at.is_none_or(|at| clock.since(at) >= POLL_EVERY) {
            self.found_at = Some(Instant::now());
            self.find()?;
        }
        self.write_waiting();
        self.poll();
        self.send_reads()?;
        if self.known.is_empty() && self.empty_at.is_none_or(|at| clock.since(at) >= POLL_EVERY) {
            self.empty_at = Some(Instant::now());
            write_message(&mut self.output, &DriverMessage::State(State::EMPTY))?;
        }
        Ok(())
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
        while let Some(seq) = self.next_write(&done) {
            done.push(seq);
            self.write_one(seq);
            if self.closed.is_some() {
                return;
            }
        }
    }

    /// The oldest waiting set, not in `done`, of an input that may write
    /// now.
    fn next_write(&mut self, done: &[u64]) -> Option<u64> {
        if !self.in_control {
            return None;
        }
        let clock = self.clock;
        let mut tried: Vec<(usize, usize)> = Vec::new();
        for waiting in &self.waiting {
            let Some((box_index, track)) = self.track(&waiting.set.device, waiting.set.input)
            else {
                continue;
            };
            if tried.contains(&(box_index, track)) {
                continue;
            }
            tried.push((box_index, track));
            let known = &mut self.known[box_index];
            let mute = known.longest_mute + MUTE_MARGIN;
            if clock.since(self.started) <= mute {
                continue;
            }
            let track = &mut known.tracks[track];
            if track
                .turn
                .as_ref()
                .is_some_and(|turn| clock.since(turn.at) > mute)
            {
                track.turn = None;
            }
            if track.turn.is_none() && !done.contains(&waiting.seq) {
                return Some(waiting.seq);
            }
        }
        None
    }

    /// Reads the input of the set `seq`, makes the check, and writes.
    fn write_one(&mut self, seq: u64) {
        let Some(waiting) = self.waiting.iter().find(|w| w.seq == seq) else {
            return;
        };
        let set = waiting.set.clone();
        let Some((box_index, track)) = self.track(&set.device, set.input) else {
            return;
        };
        let Some(read) = self.read(box_index, track) else {
            return;
        };
        self.drain();
        let clock = self.clock;
        let valid = self.in_control
            && (self.waiting.iter()).any(|w| w.seq == seq && clock.since(w.arrived) < SET_LIFE);
        if !valid || self.closed.is_some() {
            return;
        }
        self.waiting.retain(|w| w.seq != seq);
        match self.driver.write(&set.device, set.input, set.value, &read) {
            Ok(()) => {
                self.known[box_index].tracks[track].turn = Some(Turn {
                    value: set.value,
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
    /// [`POLL_EVERY`] ago, or waiting to show a write. A turn ends after
    /// the box's longest mute also when no read shows its value.
    fn poll(&mut self) {
        let clock = self.clock;
        for box_index in 0..self.known.len() {
            let mute = self.known[box_index].longest_mute + MUTE_MARGIN;
            for track in 0..self.known[box_index].tracks.len() {
                let t = &mut self.known[box_index].tracks[track];
                if t.turn
                    .as_ref()
                    .is_some_and(|turn| clock.since(turn.at) > mute)
                {
                    t.turn = None;
                }
                let t = &self.known[box_index].tracks[track];
                let due =
                    t.turn.is_some() || t.read_at.is_none_or(|at| clock.since(at) >= POLL_EVERY);
                let read = (self.reads.iter())
                    .any(|(index, state)| *index == box_index && state.input == t.number);
                if due && !read {
                    self.read(box_index, track);
                }
            }
        }
    }

    /// Reads one input, notes the state for this pass, and ends the turn
    /// of a write that the read shows.
    fn read(&mut self, box_index: usize, track: usize) -> Option<Values> {
        let known = &mut self.known[box_index];
        let number = known.tracks[track].number;
        let values = match self.driver.read(&known.device.id, number) {
            Ok(values) => Some(values),
            Err(why) => {
                eprintln!("{} input {number} does not answer: {why}", known.device.id);
                None
            }
        };
        let t = &mut known.tracks[track];
        t.read_at = Some(Instant::now());
        if let (Some(turn), Some(values)) = (&t.turn, values)
            && values.show(turn.value)
        {
            t.turn = None;
        }
        self.reads
            .retain(|(index, state)| !(*index == box_index && state.input == number));
        self.reads.push((
            box_index,
            InputState {
                input: number,
                values,
            },
        ));
        values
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
