//! The example preamp driver: one simulated box in the shape of an Allen &
//! Heath DT, written with `lambda-preamp-driver`.
//!
//! The box ([`SimBox`]) has 16 inputs. One write carries gain, pad and
//! 48 V together, and its reply is an echo of the write. A pad change mutes
//! the input for 100 ms and a 48 V change for 2 s; during a mute a read
//! shows the old record. Gain is whole dB, +5 to +60. The box keeps its own
//! state, has no boot number unless a setting gives it one, and a second
//! controller can change it from outside the driver.
//!
//! The box answers one request with all 16 inputs, as a DT's "get all"
//! does ([`Driver::read_all`]), unless a test turns that off.
//!
//! The program takes its test switches from three places (README.md): the
//! settings of the hello (`time-scale`, `boot-number`), the file `control`
//! in its state directory, read about once a second, and the file
//! [`STAY_FILE`] in its working directory (the package), read at start: with
//! it, the program does not exit when its input closes. It appends each
//! write that the box takes from it to the file `writes` there, so a host
//! test can see what reached the box.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lambda_preamp_driver::{
    Clock, Device, Driver, Found, GainSpan, HostHello, Input, MAX_MESSAGE_BYTES, Offer, Value,
    Values,
};

/// The package name, as in `driver.json`.
pub const NAME: &str = "example";
/// The device ID of the simulated box: from its "hardware", not its name.
pub const DEVICE_ID: &str = "SIM-DT-0001";
/// The inputs of the box.
pub const INPUTS: u16 = 16;
/// The mute of a pad change.
pub const PAD_MUTE: Duration = Duration::from_millis(100);
/// The mute of a 48 V change, the longest mute of the box.
pub const PHANTOM_MUTE: Duration = Duration::from_secs(2);
/// The lowest and highest gain of the box, whole dB.
pub const GAIN_DB: (i32, i32) = (5, 60);
/// With this file in its working directory, the program does not exit
/// when its input closes: a test of a host that must kill it.
pub const STAY_FILE: &str = "test-stay-on-close";

/// The record of every extra box's input (`boxes N`): it takes no write.
const EXTRA: Record = Record {
    gain_db: 20,
    pad: false,
    phantom: false,
};

/// The record of one input, as the box holds and writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// The gain, whole dB within [`GAIN_DB`].
    pub gain_db: i32,
    /// The pad.
    pub pad: bool,
    /// 48 V.
    pub phantom: bool,
}

impl Record {
    /// The record nearest to `values`: the gain rounded to whole dB and
    /// clamped to [`GAIN_DB`]. A gain that is not a number gives the lowest.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the gain is rounded and clamped to the box's small range first"
    )]
    pub fn nearest(values: &Values) -> Self {
        let (low, high) = GAIN_DB;
        let gain = if values.gain_db.is_nan() {
            low
        } else {
            values.gain_db.round().clamp(low as f32, high as f32) as i32
        };
        Self {
            gain_db: gain,
            pad: values.pad,
            phantom: values.phantom,
        }
    }

    /// The values that a read reports.
    #[expect(
        clippy::cast_precision_loss,
        reason = "the gain is within the box's range"
    )]
    pub const fn values(self) -> Values {
        Values {
            gain_db: self.gain_db as f32,
            pad: self.pad,
            phantom: self.phantom,
            high_pass_hz: None,
        }
    }
}

/// A write that the box took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Logged {
    /// When it came.
    pub at: Instant,
    /// The input.
    pub input: u16,
    /// The record.
    pub record: Record,
    /// True for the driver, false for the second controller.
    pub by_driver: bool,
}

/// The values that a read reports in place of the box's, to test a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// A gain of 80 dB, out of the offer.
    Range,
    /// The gain plus 0.5 dB, between two offered values.
    Step,
    /// A gain that is not a number.
    Nan,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    /// What a read shows.
    now: Record,
    /// A record that waits for the end of its mute.
    next: Option<(Record, Instant)>,
}

/// The simulated box. A test holds it in an `Arc<Mutex<_>>` with the
/// driver, to move it as a second controller and to read its true state.
#[derive(Debug)]
pub struct SimBox {
    clock: Clock,
    slots: Vec<Slot>,
    boot: Option<u64>,
    present: bool,
    bad: Option<Bad>,
    slow: Option<(u16, Duration)>,
    writes: Vec<Logged>,
    /// True while the box answers one request with every input.
    whole: bool,
    /// The reads of one input, and the reads of the whole box.
    reads: (usize, usize),
}

impl SimBox {
    /// A box with every input at +20 dB, pad out, 48 V off. With
    /// `boot_number` it reports boot number 1.
    pub fn new(clock: Clock, boot_number: bool) -> Self {
        let record = Record {
            gain_db: 20,
            pad: false,
            phantom: false,
        };
        Self {
            clock,
            slots: vec![
                Slot {
                    now: record,
                    next: None
                };
                usize::from(INPUTS)
            ],
            boot: boot_number.then_some(1),
            present: true,
            bad: None,
            slow: None,
            writes: Vec::new(),
            whole: true,
            reads: (0, 0),
        }
    }

    fn slot(&mut self, input: u16) -> Option<&mut Slot> {
        let slot = self.slots.get_mut(usize::from(input))?;
        if let Some((record, until)) = slot.next
            && Instant::now() >= until
        {
            slot.now = record;
            slot.next = None;
        }
        Some(slot)
    }

    /// What a read of `input` shows now: the old record during a mute.
    pub fn read(&mut self, input: u16) -> Option<Record> {
        self.slot(input).map(|slot| slot.now)
    }

    /// The record that `input` has once its mute ends.
    pub fn settled(&mut self, input: u16) -> Option<Record> {
        (self.slot(input)).map(|slot| slot.next.map_or(slot.now, |(record, _)| record))
    }

    /// Puts a record in place at once, as the box kept it from before.
    pub fn put(&mut self, input: u16, record: Record) {
        if let Some(slot) = self.slots.get_mut(usize::from(input)) {
            *slot = Slot {
                now: record,
                next: None,
            };
        }
    }

    /// Takes one write of a whole record and gives its echo. A pad change
    /// mutes for [`PAD_MUTE`], a 48 V change for [`PHANTOM_MUTE`].
    fn take(&mut self, input: u16, record: Record, by_driver: bool) -> Option<Record> {
        let clock = self.clock;
        let slot = self.slot(input)?;
        let base = slot.next.map_or(slot.now, |(record, _)| record);
        let mute = [
            (base.pad != record.pad).then_some(PAD_MUTE),
            (base.phantom != record.phantom).then_some(PHANTOM_MUTE),
        ]
        .into_iter()
        .flatten()
        .max();
        let until = [
            slot.next.map(|(_, until)| until),
            mute.map(|mute| Instant::now() + clock.real(mute)),
        ]
        .into_iter()
        .flatten()
        .max();
        match until {
            Some(until) => slot.next = Some((record, until)),
            None => slot.now = record,
        }
        self.writes.push(Logged {
            at: Instant::now(),
            input,
            record,
            by_driver,
        });
        Some(record)
    }

    /// The driver's write: the box takes it and echoes it.
    pub fn write(&mut self, input: u16, record: Record) -> Option<Record> {
        self.take(input, record, true)
    }

    /// The second controller changes one value: it reads the box and
    /// writes the whole record back, as the driver does.
    pub fn second_controller(&mut self, input: u16, value: Value) {
        if let Some(record) = self.read(input) {
            let record = Record::nearest(&record.values().with(value));
            self.take(input, record, false);
        }
    }

    /// The box boots: every input to +5 dB, pad in, 48 V off, and the next
    /// boot number if it has one.
    pub fn reboot(&mut self) {
        let record = Record {
            gain_db: GAIN_DB.0,
            pad: true,
            phantom: false,
        };
        for input in 0..INPUTS {
            self.put(input, record);
        }
        self.boot = self.boot.map(|boot| boot + 1);
    }

    /// The writes that the box took, in order.
    pub fn writes(&self) -> &[Logged] {
        &self.writes
    }

    /// The boot number, if the box has one.
    pub const fn boot(&self) -> Option<u64> {
        self.boot
    }

    /// The box goes away (`false`: no read or write answers, and the driver
    /// does not find it) or comes back.
    pub const fn set_present(&mut self, present: bool) {
        self.present = present;
    }

    /// Reads report bad values, or the box's again (`None`).
    pub const fn set_bad(&mut self, bad: Option<Bad>) {
        self.bad = bad;
    }

    /// The next read of `input` alone takes `delay` of driver time.
    pub const fn slow_once(&mut self, input: u16, delay: Duration) {
        self.slow = Some((input, delay));
    }

    /// The box answers one request with every input (`true`, as it
    /// starts), or only one input a request.
    pub const fn set_whole_reads(&mut self, whole: bool) {
        self.whole = whole;
    }

    /// How many reads of one input and of the whole box the driver made.
    pub const fn reads(&self) -> (usize, usize) {
        self.reads
    }

    /// What a read of `input` reports: the box's record, or the bad values
    /// of a test.
    fn report(&mut self, input: u16) -> Result<Values, String> {
        if !self.present {
            return Err("the box does not answer".into());
        }
        let values = self.read(input).ok_or("no such input")?.values();
        Ok(match self.bad {
            None => values,
            Some(Bad::Range) => Values {
                gain_db: 80.0,
                ..values
            },
            Some(Bad::Step) => Values {
                gain_db: values.gain_db + 0.5,
                ..values
            },
            Some(Bad::Nan) => Values {
                gain_db: f32::NAN,
                ..values
            },
        })
    }
}

/// The example driver over a [`SimBox`].
pub struct ExampleDriver {
    sim: Arc<Mutex<SimBox>>,
    clock: Clock,
    /// The control file, and how many of its lines are applied.
    control: Option<(PathBuf, usize)>,
    /// The log of the writes that the box took.
    writes: Option<PathBuf>,
    /// True while input 1 announces an offer whose gain step is not a
    /// number.
    bad_offer: bool,
    /// Boxes of one input each beside the simulated DT, with device IDs
    /// new to each process: a faulty driver for a host test.
    extra: u16,
}

impl ExampleDriver {
    /// A driver over a box that a test holds, with no control file.
    pub const fn new(sim: Arc<Mutex<SimBox>>, clock: Clock) -> Self {
        Self {
            sim,
            clock,
            control: None,
            writes: None,
            bad_offer: false,
            extra: 0,
        }
    }

    /// The driver of the program: its own box, made from the settings of
    /// the hello, and the control file in the state directory.
    ///
    /// # Errors
    ///
    /// A setting that is not valid.
    pub fn from_hello(hello: &HostHello) -> Result<Self, String> {
        let scale = match hello.setting("time-scale").unwrap_or("") {
            "" => 1,
            text => {
                (text.parse()).map_err(|_| format!("time-scale {text:?} is not a whole number"))?
            }
        };
        let boot = match hello.setting("boot-number").unwrap_or("") {
            "" | "off" => false,
            "on" => true,
            text => return Err(format!("boot-number {text:?} is not on or off")),
        };
        let clock = Clock::scaled(scale);
        let sim = Arc::new(Mutex::new(SimBox::new(clock, boot)));
        let dir = (!hello.state_dir.is_empty()).then(|| PathBuf::from(&hello.state_dir));
        // A driver that starts again does not apply the lines of the one
        // before it (a `stop` would end it again).
        let control = dir.as_ref().map(|dir| {
            let path = dir.join("control");
            let before = fs::read_to_string(&path).map_or(0, |text| text.lines().count());
            (path, before)
        });
        Ok(Self {
            sim,
            clock,
            control,
            writes: dir.map(|dir| dir.join("writes")),
            bad_offer: false,
            extra: 0,
        })
    }

    /// Appends one write to the log `writes`: the process ID, the Unix
    /// time in ms, the input, and the record (gain, pad and 48 V as 1 or 0).
    fn log(&self, input: u16, record: Record) {
        let Some(path) = &self.writes else {
            return;
        };
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_millis());
        let line = format!(
            "{} {ms} {input} {} {} {}\n",
            std::process::id(),
            record.gain_db,
            u8::from(record.pad),
            u8::from(record.phantom)
        );
        let written = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(line.as_bytes()));
        if let Err(error) = written {
            eprintln!("{NAME}: the write log failed: {error}");
        }
    }

    fn sim(&self) -> MutexGuard<'_, SimBox> {
        self.sim.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies the lines of the control file that are new since the last
    /// call.
    fn apply_control(&mut self) {
        let Some((path, applied)) = &mut self.control else {
            return;
        };
        let Ok(text) = fs::read_to_string(&*path) else {
            return;
        };
        let lines: Vec<String> = text.lines().skip(*applied).map(str::to_owned).collect();
        *applied += lines.len();
        for line in lines {
            if let Err(why) = self.command(&line) {
                eprintln!("{NAME}: control line {line:?} is ignored: {why}");
            }
        }
    }

    fn command(&mut self, line: &str) -> Result<(), String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let on_off = |word: &str| match word {
            "on" => Ok(true),
            "off" => Ok(false),
            _ => Err(format!("{word:?} is not on or off")),
        };
        match words.as_slice() {
            [] => {}
            ["stop"] => std::process::exit(0),
            ["silent"] => loop {
                thread::sleep(Duration::from_hours(1));
            },
            ["too-long"] => {
                let len = u32::try_from(MAX_MESSAGE_BYTES + 1).unwrap_or(u32::MAX);
                let mut frame = len.to_be_bytes().to_vec();
                frame.resize(MAX_MESSAGE_BYTES + 5, 0xa0);
                let mut out = io::stdout().lock();
                out.write_all(&frame)
                    .and_then(|()| out.flush())
                    .map_err(|error| error.to_string())?;
            }
            ["bad", "offer"] => self.bad_offer = true,
            ["bad", kind] => {
                self.bad_offer &= *kind != "off";
                let bad = match *kind {
                    "range" => Some(Bad::Range),
                    "step" => Some(Bad::Step),
                    "nan" => Some(Bad::Nan),
                    "off" => None,
                    _ => return Err(format!("bad {kind:?} is not range, step, nan or off")),
                };
                self.sim().set_bad(bad);
            }
            ["set", input, kind, value] => {
                let input: u16 = input.parse().map_err(|_| "no such input".to_owned())?;
                let value = match *kind {
                    "gain" => Value::Gain(value.parse().map_err(|_| "not a gain".to_owned())?),
                    "pad" => Value::Pad(on_off(value)?),
                    "phantom" => Value::Phantom(on_off(value)?),
                    _ => return Err(format!("{kind:?} is not gain, pad or phantom")),
                };
                self.sim().second_controller(input, value);
            }
            ["reboot"] => self.sim().reboot(),
            ["boxes", count] => {
                self.extra = count.parse().map_err(|_| "not a count".to_owned())?;
            }
            ["away"] => self.sim().set_present(false),
            ["back"] => self.sim().set_present(true),
            _ => return Err("unknown command".into()),
        }
        Ok(())
    }
}

impl Driver for ExampleDriver {
    fn devices(&mut self) -> Vec<Found> {
        self.apply_control();
        if !self.sim().present {
            return Vec::new();
        }
        let offer = Offer {
            gain: vec![GainSpan {
                min: 5.0,
                max: 60.0,
                step: 1.0,
            }],
            pad: true,
            phantom: true,
            high_pass: None,
            pad_settle_ms: 100,
        };
        let inputs = (0..INPUTS)
            .map(|number| {
                let mut offer = offer.clone();
                if self.bad_offer && number == 1 {
                    offer.gain[0].step = f32::NAN;
                }
                Input {
                    number,
                    name: format!("In {}", number + 1),
                    offer,
                    route: None,
                }
            })
            .collect();
        let extra = (0..self.extra).map(|index| Found {
            device: Device {
                id: format!("SIM-{}-{index}", std::process::id()),
                name: format!("Extra {index}"),
                inputs: vec![Input {
                    number: 0,
                    name: "In 1".into(),
                    offer: offer.clone(),
                    route: None,
                }],
            },
            longest_mute: PHANTOM_MUTE,
        });
        std::iter::once(Found {
            device: Device {
                id: DEVICE_ID.into(),
                name: "Simulated DT".into(),
                inputs,
            },
            longest_mute: PHANTOM_MUTE,
        })
        .chain(extra)
        .collect()
    }

    fn read(&mut self, device: &str, input: u16) -> Result<Values, String> {
        if device != DEVICE_ID {
            return Ok(EXTRA.values());
        }
        let slow = self.sim().slow.filter(|(slow, _)| *slow == input);
        if let Some((_, delay)) = slow {
            self.sim().slow = None;
            self.clock.sleep(delay);
        }
        let mut sim = self.sim();
        sim.reads.0 += 1;
        sim.report(input)
    }

    fn read_all(&mut self, device: &str) -> Option<Result<Vec<(u16, Values)>, String>> {
        if device != DEVICE_ID {
            return Some(Ok(vec![(0, EXTRA.values())]));
        }
        let mut sim = self.sim();
        if !sim.whole {
            return None;
        }
        sim.reads.1 += 1;
        Some(
            (0..INPUTS)
                .map(|input| Ok((input, sim.report(input)?)))
                .collect(),
        )
    }

    fn write(
        &mut self,
        device: &str,
        input: u16,
        value: Value,
        read: &Values,
    ) -> Result<(), String> {
        if device != DEVICE_ID {
            return Err("an extra box takes no write".into());
        }
        let mut sim = self.sim();
        if !sim.present {
            return Err("the box does not answer".into());
        }
        // A DT writes the whole record: every other field as the read just
        // before gave it. The bad values of a test go to the host only, so
        // a write then builds on the box's own record.
        let read = match sim.bad {
            None => *read,
            Some(_) => sim.read(input).ok_or("no such input")?.values(),
        };
        // The reply is an echo of the write, which is no state.
        let record = Record::nearest(&read.with(value));
        let _echo = sim.write(input, record);
        drop(sim);
        self.log(input, record);
        Ok(())
    }

    fn boot(&mut self, _device: &str) -> Option<u64> {
        self.sim().boot
    }

    fn clock(&self) -> Clock {
        self.clock
    }
}
