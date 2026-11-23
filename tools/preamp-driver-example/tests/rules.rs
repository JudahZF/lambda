//! The rules for a driver (plan section 03), each as a scripted session of
//! the harness with the example driver in this process. The clock runs 10
//! times faster than real time: the 2 s of a 48 V mute pass in 200 ms.

#![allow(clippy::float_cmp, reason = "the box's gains are whole dB")]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lambda_preamp_driver::harness::{Received, Session};
use lambda_preamp_driver::{
    Clock, DriverMessage, Error, HostHello, HostMessage, InputState, PROTOCOL, State, Value, Values,
};
use preamp_driver_example::{DEVICE_ID, ExampleDriver, INPUTS, NAME, Record, SimBox};

const CLOCK: Clock = Clock::scaled(10);

fn secs(secs: f32) -> Duration {
    Duration::from_secs_f32(secs)
}

type Shared = Arc<Mutex<SimBox>>;

fn new_box() -> Shared {
    Arc::new(Mutex::new(SimBox::new(CLOCK, false)))
}

fn sim(shared: &Shared) -> MutexGuard<'_, SimBox> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session with the driver over `shared`, after the hello.
fn start(shared: &Shared) -> Session {
    let for_driver = Arc::clone(shared);
    let mut session = Session::in_process(NAME, "test", CLOCK, move |_| {
        Ok(ExampleDriver::new(for_driver, CLOCK))
    })
    .unwrap();
    session.hello(&[], Path::new("")).unwrap();
    session
}

/// A session in control, after the driver's start guard (the box's 2 s
/// longest mute) has passed.
fn ready(shared: &Shared) -> Session {
    let mut session = start(shared);
    session.in_control(true).unwrap();
    session.collect(secs(2.5));
    session
}

/// The input 0 values of a state message, if it has them.
fn input_0(message: &DriverMessage) -> Option<Values> {
    match message {
        DriverMessage::State(State { inputs, .. }) => {
            (inputs.iter()).find(|state| state.input == 0)?.values
        }
        _ => None,
    }
}

/// The driver's writes to input 0 after `after`.
fn driver_writes(shared: &Shared, after: Instant) -> Vec<Record> {
    (sim(shared).writes().iter())
        .filter(|w| w.by_driver && w.input == 0 && w.at > after)
        .map(|w| w.record)
        .collect()
}

/// Sends a set for input 0 and returns its number.
fn set(session: &mut Session, value: Value) -> u64 {
    session.set(DEVICE_ID, 0, value).unwrap()
}

/// The input 0 values and `done` of a state message, if it has both.
fn done_0(message: &DriverMessage) -> Option<(Values, u64)> {
    match message {
        DriverMessage::State(State { inputs, .. }) => {
            let state = inputs.iter().find(|state| state.input == 0)?;
            Some((state.values?, state.done?))
        }
        _ => None,
    }
}

fn phantom_on(shared: &Shared) {
    let record = sim(shared).settled(0).unwrap();
    sim(shared).put(
        0,
        Record {
            phantom: true,
            ..record
        },
    );
}

/// Rule: a whole-record write sends back every other field as the read
/// just before gave it. 48 V that a second controller switched off stays
/// off through a gain set.
#[test]
fn phantom_switched_off_by_another_controller_stays_off_through_a_gain_set() {
    let shared = new_box();
    phantom_on(&shared);
    let mut session = ready(&shared);
    sim(&shared).second_controller(0, Value::Phantom(false));
    session.collect(secs(2.5));
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(1.0));
    let record = sim(&shared).settled(0).unwrap();
    assert_eq!((record.gain_db, record.phantom), (40, false));
    session.close().unwrap();
}

/// Rule: one write at a time for an input. "48 V off, then gain" leaves
/// 48 V off: the gain write waits until a read shows 48 V off, so it is
/// not built from a read that still shows it on.
#[test]
fn phantom_off_then_gain_leaves_phantom_off() {
    let shared = new_box();
    phantom_on(&shared);
    let mut session = ready(&shared);
    let begin = Instant::now();
    set(&mut session, Value::Phantom(false));
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(3.0));
    // The host sends the gain again when it is not confirmed.
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(1.0));
    let writes = driver_writes(&shared, begin);
    assert!(
        !writes.is_empty() && writes.iter().all(|w| !w.phantom),
        "{writes:?}"
    );
    let record = sim(&shared).settled(0).unwrap();
    assert_eq!((record.gain_db, record.phantom), (40, false));
    session.close().unwrap();
}

/// Rule: the turn holds after a write until a read shows the value, also
/// when the write came late in the set's 2 s. "48 V off" that waited about
/// 1.5 s behind a "48 V on", then gain: 48 V stays off.
#[test]
fn phantom_off_written_late_then_gain_leaves_phantom_off() {
    let shared = new_box();
    let mut session = ready(&shared);
    let begin = Instant::now();
    set(&mut session, Value::Phantom(true));
    session.collect(secs(0.5));
    let off_sent = Instant::now();
    set(&mut session, Value::Phantom(false));
    let off_written = loop {
        session.collect(secs(0.05));
        let written = (sim(&shared).writes().iter())
            .find(|w| w.by_driver && w.input == 0 && !w.record.phantom && w.at > begin)
            .map(|w| w.at);
        if let Some(at) = written {
            break at;
        }
        assert!(CLOCK.since(begin) < secs(4.0), "48 V off was never written");
    };
    assert!(
        CLOCK
            .since(off_sent)
            .saturating_sub(CLOCK.since(off_written))
            > secs(1.0)
    );
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(2.5));
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(1.0));
    let after_off: Vec<Record> = driver_writes(&shared, off_written);
    assert!(after_off.iter().all(|w| !w.phantom), "{after_off:?}");
    let record = sim(&shared).settled(0).unwrap();
    assert_eq!((record.gain_db, record.phantom), (40, false));
    session.close().unwrap();
}

/// Rule: a state comes from a read after the write, never from the echo.
/// The box echoes "48 V on" at once but reads the old record for 2 s: the
/// state sent at once after the write shows 48 V off, a later one on.
#[test]
fn the_state_after_an_echo_shows_the_read_value() {
    let shared = new_box();
    let mut session = ready(&shared);
    set(&mut session, Value::Phantom(true));
    let written = loop {
        session.collect(secs(0.05));
        if let Some(write) = sim(&shared).writes().first() {
            break session.now().saturating_sub(CLOCK.since(write.at));
        }
    };
    let first = loop {
        let state = session
            .next_where(secs(1.0), |m| input_0(m).is_some())
            .unwrap();
        if state.at > written {
            break state;
        }
    };
    assert!(!input_0(&first.message).unwrap().phantom);
    assert!(first.at < written + secs(0.5));
    let on = session.next_where(secs(3.0), |m| input_0(m).is_some_and(|v| v.phantom));
    assert!(on.unwrap().at > first.at + secs(1.5));
    session.close().unwrap();
}

/// Wait for the state of a poll that read input 0, so that its next poll
/// read is about 1 s away and the next read of input 0 is a write's.
fn after_a_poll(session: &mut Session) -> Received {
    session
        .next_where(secs(2.0), |m| input_0(m).is_some())
        .unwrap()
}

/// Rule: a set that is not written is void 2 s after it arrived, counted
/// from its arrival on the input thread. A read of 2.5 s makes it older
/// than 2 s at the check before the write: it is dropped.
#[test]
fn a_set_older_than_2_s_at_the_write_is_dropped() {
    let shared = new_box();
    let mut session = ready(&shared);
    after_a_poll(&mut session);
    let begin = Instant::now();
    sim(&shared).slow_once(0, secs(2.5));
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(4.0));
    assert_eq!(driver_writes(&shared, begin), []);
    assert_eq!(sim(&shared).settled(0).unwrap().gain_db, 20);
    session.close().unwrap();
}

/// Rule: no write before the first `InControl` that is true, and each
/// `InControl` voids the sets that wait.
#[test]
fn no_write_before_in_control() {
    let shared = new_box();
    let mut session = start(&shared);
    session.collect(secs(2.5));
    set(&mut session, Value::Gain(30.0));
    session.collect(secs(0.5));
    assert!(sim(&shared).writes().is_empty());
    session.in_control(true).unwrap();
    session.collect(secs(1.0));
    assert!(sim(&shared).writes().is_empty(), "InControl voids the set");
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(1.0));
    assert_eq!(sim(&shared).settled(0).unwrap().gain_db, 40);
    session.close().unwrap();
}

/// Rule: the check just before the write sees what arrived during the
/// read. An `InControl` false that arrives while the driver reads the
/// input stops the write; in control again, the next set is written.
#[test]
fn in_control_false_during_the_read_stops_the_write() {
    let shared = new_box();
    let mut session = ready(&shared);
    after_a_poll(&mut session);
    let begin = Instant::now();
    sim(&shared).slow_once(0, secs(1.0));
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(0.4));
    session.in_control(false).unwrap();
    session.collect(secs(1.5));
    assert_eq!(driver_writes(&shared, begin), []);
    session.in_control(true).unwrap();
    set(&mut session, Value::Gain(40.0));
    session.collect(secs(1.0));
    assert_eq!(sim(&shared).settled(0).unwrap().gain_db, 40);
    session.close().unwrap();
}

/// Rule: a newer set for the same input and kind replaces one that waits.
/// "48 V on" waits behind a pad write; "48 V off" replaces it, so 48 V is
/// never switched on.
#[test]
fn phantom_on_that_waits_then_off_leaves_the_box_off() {
    let shared = new_box();
    let mut session = ready(&shared);
    let begin = Instant::now();
    set(&mut session, Value::Pad(true));
    set(&mut session, Value::Phantom(true));
    set(&mut session, Value::Phantom(false));
    session.collect(secs(3.0));
    let writes = driver_writes(&shared, begin);
    assert!(writes.iter().all(|w| !w.phantom), "{writes:?}");
    let record = sim(&shared).settled(0).unwrap();
    assert!(record.pad && !record.phantom);
    session.close().unwrap();
}

/// Rule: a driver that knows no box sends the empty state, at once and
/// then at least every 5 s, so that the host does not take it for one
/// that hangs.
#[test]
fn a_driver_with_no_box_sends_its_empty_state() {
    let shared = new_box();
    sim(&shared).set_present(false);
    let mut session = start(&shared);
    let started = session.now();
    let received = session.collect(secs(11.0));
    assert!(
        received
            .iter()
            .all(|r| r.message == DriverMessage::State(State::EMPTY))
    );
    let times: Vec<Duration> = received.iter().map(|r| r.at).collect();
    assert!(times.first().is_some_and(|at| *at < started + secs(1.0)));
    assert!(
        times
            .windows(2)
            .all(|pair| pair[1].saturating_sub(pair[0]) <= secs(5.0))
    );
    assert!(
        times
            .last()
            .is_some_and(|at| *at > session.now().saturating_sub(secs(5.0)))
    );
    session.close().unwrap();
}

/// Rule: after a start, no write to a box until more than its longest
/// mute has passed. A driver that starts again while its last 48 V write
/// still mutes would read the old record and write 48 V off with a gain.
#[test]
fn a_driver_that_starts_inside_a_mute_writes_nothing_until_the_mute_has_passed() {
    let shared = new_box();
    let mut first = ready(&shared);
    set(&mut first, Value::Phantom(true));
    first
        .next_where(secs(1.0), |m| input_0(m).is_some())
        .unwrap();
    first.close().unwrap();

    let restart = Instant::now();
    let mut second = start(&shared);
    second.in_control(true).unwrap();
    for _ in 0..8 {
        set(&mut second, Value::Gain(40.0));
        second.collect(secs(0.5));
    }
    let writes: Vec<Instant> = (sim(&shared).writes().iter())
        .filter(|w| w.by_driver && w.at > restart)
        .map(|w| w.at)
        .collect();
    assert!(!writes.is_empty());
    assert!(
        writes
            .iter()
            .all(|at| *at - restart > CLOCK.real(secs(2.0)))
    );
    let record = sim(&shared).settled(0).unwrap();
    assert_eq!((record.gain_db, record.phantom), (40, true));
    second.close().unwrap();
}

/// Rule: a state of every announced input within 1 s of the announcement,
/// and then again at least every 5 s.
#[test]
fn every_announced_input_gets_a_state_within_1_s_and_again_within_5_s() {
    let shared = new_box();
    let mut session = start(&shared);
    let device = session
        .next_where(secs(1.0), |m| matches!(m, DriverMessage::Device(_)))
        .unwrap();
    let received = session.collect(secs(8.0));
    let end = session.now();
    for input in 0..INPUTS {
        let times: Vec<Duration> = (received.iter())
            .filter(|r| match &r.message {
                DriverMessage::State(State {
                    device: Some(id),
                    inputs,
                    ..
                }) => id == DEVICE_ID && inputs.iter().any(|s: &InputState| s.input == input),
                _ => false,
            })
            .map(|r| r.at)
            .collect();
        assert!(times.first().is_some_and(|at| *at <= device.at + secs(1.0)));
        assert!(
            times
                .windows(2)
                .all(|pair| pair[1].saturating_sub(pair[0]) <= secs(5.0))
        );
        assert!(
            times
                .last()
                .is_some_and(|at| end.saturating_sub(*at) <= secs(5.0))
        );
    }
    session.close().unwrap();
}

/// Review finding 1: a state's `done` answers the set numbers. A set is in
/// it only once a read shows its value: during the 2 s mute of a 48 V on,
/// every state shows 48 V off and leaves the on out. A set that is dropped
/// (expired before its write, or voided by an `InControl`) is in it with
/// the box's own value, so the host sends again.
#[test]
fn a_states_done_counts_a_set_only_after_a_read_shows_it_or_it_was_dropped() {
    let shared = new_box();
    let mut session = ready(&shared);
    let gain = set(&mut session, Value::Gain(40.0));
    let shown = session
        .next_where(secs(2.0), |m| {
            done_0(m).is_some_and(|(_, done)| done >= gain)
        })
        .unwrap();
    assert_eq!(done_0(&shown.message).unwrap().0.gain_db, 40.0);

    let on = set(&mut session, Value::Phantom(true));
    let muted: Vec<(Values, u64)> = (session.collect(secs(1.5)).iter())
        .filter_map(|r| done_0(&r.message))
        .collect();
    assert!(!muted.is_empty());
    assert!(
        muted
            .iter()
            .all(|(values, done)| !values.phantom && *done < on),
        "{muted:?}"
    );
    let after = session
        .next_where(secs(2.0), |m| done_0(m).is_some_and(|(_, done)| done >= on))
        .unwrap();
    assert!(done_0(&after.message).unwrap().0.phantom);

    after_a_poll(&mut session);
    let begin = Instant::now();
    sim(&shared).slow_once(0, secs(2.5));
    let expired = set(&mut session, Value::Gain(30.0));
    let dropped = session
        .next_where(secs(5.0), |m| {
            done_0(m).is_some_and(|(_, done)| done >= expired)
        })
        .unwrap();
    assert_eq!(done_0(&dropped.message).unwrap().0.gain_db, 40.0);
    assert_eq!(driver_writes(&shared, begin), [], "never written");

    session.in_control(false).unwrap();
    let voided = set(&mut session, Value::Gain(30.0));
    session.in_control(false).unwrap();
    let sent = session.now();
    let over = session
        .next_where(secs(2.0), |m| {
            done_0(m).is_some_and(|(_, done)| done >= voided)
        })
        .unwrap();
    assert!(over.at < sent + secs(1.5), "the void, not the expiry");
    assert_eq!(done_0(&over.message).unwrap().0.gain_db, 40.0);
    session.close().unwrap();
}

/// Plan section 03 (review finding 15): a box that answers one request
/// with all its inputs is read in one call for each poll of its 16
/// inputs; without that, the crate reads each input alone.
#[test]
fn a_poll_of_16_inputs_is_one_call_of_read_all() {
    let shared = new_box();
    let mut session = start(&shared);
    let all = |m: &DriverMessage| matches!(m, DriverMessage::State(State { inputs, .. }) if inputs.len() == usize::from(INPUTS));
    session.next_where(secs(1.0), all).unwrap();
    let before = sim(&shared).reads();
    let polls = (session.collect(secs(3.0)).iter())
        .filter(|r| all(&r.message))
        .count();
    let (one, whole) = sim(&shared).reads();
    assert_eq!(one, before.0, "no read of one input");
    assert_eq!(
        whole - before.1,
        polls,
        "one call for each state of 16 inputs"
    );
    assert!(polls >= 2);

    sim(&shared).set_whole_reads(false);
    session.collect(secs(1.5));
    let before = sim(&shared).reads();
    session.collect(secs(2.0));
    let (one, whole) = sim(&shared).reads();
    assert_eq!(whole, before.1);
    assert!(one - before.0 >= usize::from(INPUTS), "one read each");
    session.close().unwrap();
}

/// Review finding 13: a driver whose `make` fails ends with its own error,
/// in words that say so, not as a message that does not match the schema.
#[test]
fn a_driver_that_cannot_start_ends_with_the_reason() {
    let mut session = Session::in_process(NAME, "test", CLOCK, |_| {
        Err::<ExampleDriver, _>("no interface eth9".to_owned())
    })
    .unwrap();
    session.hello(&[], Path::new("")).unwrap();
    let error = session.close().unwrap_err();
    assert!(matches!(&error, Error::Start(why) if why == "no interface eth9"));
    assert_eq!(
        error.to_string(),
        "the driver could not start: no interface eth9"
    );
}

/// Review finding 14: a host whose hello does not list the crate's
/// protocol gets the driver's hello, and the driver ends with that reason
/// before it makes the driver: no box is written.
#[test]
fn a_host_without_the_protocol_gets_a_hello_and_the_driver_ends() {
    let shared = new_box();
    let made = Arc::new(AtomicBool::new(false));
    let (for_driver, flag) = (Arc::clone(&shared), Arc::clone(&made));
    let mut session = Session::in_process(NAME, "test", CLOCK, move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(ExampleDriver::new(for_driver, CLOCK))
    })
    .unwrap();
    session
        .send(&HostMessage::Hello(HostHello {
            protocols: vec![PROTOCOL + 1, PROTOCOL + 2],
            settings: Vec::new(),
            state_dir: String::new(),
        }))
        .unwrap();
    session.in_control(true).unwrap();
    set(&mut session, Value::Phantom(true));
    let hello = session
        .next_where(secs(5.0), |m| matches!(m, DriverMessage::Hello(_)))
        .unwrap();
    assert!(matches!(hello.message, DriverMessage::Hello(h) if h.protocol == PROTOCOL));
    let error = session.close().unwrap_err();
    assert!(matches!(&error, Error::Protocol(theirs) if *theirs == [PROTOCOL + 1, PROTOCOL + 2]));
    assert!(error.to_string().contains("speaks protocol 1"), "{error}");
    assert!(!made.load(Ordering::SeqCst), "the driver was not made");
    assert!(sim(&shared).writes().is_empty());
}
