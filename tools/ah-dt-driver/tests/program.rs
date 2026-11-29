//! The DT driver as a program, as the host runs it: its manifest, a set
//! through the host protocol, and a setting that stops it at start.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use ah_dt_driver::{NAME, SimDt};
use lambda_preamp_driver::harness::Session;
use lambda_preamp_driver::{Clock, DriverMessage, MANIFEST_FILE, Manifest, State, Value};

const PROGRAM: &str = env!("CARGO_BIN_EXE_ah-dt-driver");

fn start(transport: &str) -> Session {
    let mut session = Session::spawn(&mut Command::new(PROGRAM), Clock::scaled(1)).unwrap();
    let _ = session.hello(&[("transport", transport)], &std::env::temp_dir());
    session
}

#[test]
fn the_manifest_names_the_program_and_its_settings() {
    let json = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(MANIFEST_FILE));
    let manifest = Manifest::parse(&json.unwrap()).unwrap();
    assert_eq!(manifest.name, NAME);
    assert_eq!(manifest.run, "bin/ah-dt-driver");
    let keys: Vec<&str> = manifest.settings.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["transport", "address", "name", "local-mac"]);
}

/// A gain set reaches the simulated DT as DT bytes and reads back.
#[test]
fn a_set_reaches_the_simulated_dt_and_reads_back() {
    let mut session = start("sim");
    session.in_control(true).unwrap();
    // The crate holds every write for the longest mute (2 s) and a margin
    // after a start, longer than a set lives: a set sent at once expires.
    session.collect(Duration::from_millis(2500));
    session.set(SimDt::ID, 3, Value::Gain(42.0)).unwrap();
    let seen = session.next_where(Duration::from_secs(6), |message| match message {
        DriverMessage::State(State { inputs, .. }) => inputs.iter().any(|state| {
            state.input == 3 && (state.values).is_some_and(|values| values.show(Value::Gain(42.0)))
        }),
        _ => false,
    });
    assert!(seen.is_some(), "input 3 never read +42 dB");
    session.close().unwrap();
}

#[test]
fn a_conmon_transport_without_an_address_stops_the_driver_at_start() {
    let mut session = start("conmon");
    session.collect(Duration::from_secs(1));
    assert!(session.end().is_some(), "the driver did not stop");
}
