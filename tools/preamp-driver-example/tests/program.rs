//! The example driver as a program, as the host runs it: its manifest, its
//! settings, and the switches of its control file (README.md).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use lambda_preamp_driver::harness::Session;
use lambda_preamp_driver::{Clock, DriverMessage, Error, MANIFEST_FILE, Manifest, State, Values};
use preamp_driver_example::NAME;

const CLOCK: Clock = Clock::scaled(10);
const PROGRAM: &str = env!("CARGO_BIN_EXE_preamp-driver-example");

fn secs(secs: f32) -> Duration {
    Duration::from_secs_f32(secs)
}

/// A fresh state directory for one test.
fn state_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("preamp-example-{}-{test}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(dir: &Path, line: &str) {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("control"))
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// A program session after the hello, with the clock 10 times faster.
fn start(dir: &Path, boot: &str) -> Session {
    let mut session = Session::spawn(&mut Command::new(PROGRAM), CLOCK).unwrap();
    let hello = session
        .hello(&[("time-scale", "10"), ("boot-number", boot)], dir)
        .unwrap();
    assert_eq!((hello.name.as_str(), hello.protocol), (NAME, 1));
    session
}

fn input(message: &DriverMessage, number: u16) -> Option<(Values, Option<u64>)> {
    match message {
        DriverMessage::State(State { inputs, boot, .. }) => {
            let state = inputs.iter().find(|state| state.input == number)?;
            Some((state.values?, *boot))
        }
        _ => None,
    }
}

/// The folder is a package: its manifest reads, names the program, and
/// lists the two settings of the switches.
#[test]
fn the_manifest_names_the_program_and_its_settings() {
    let json = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(MANIFEST_FILE));
    let manifest = Manifest::parse(&json.unwrap()).unwrap();
    assert_eq!(manifest.name, NAME);
    assert_eq!(manifest.run, "bin/preamp-driver-example");
    let keys: Vec<&str> = manifest.settings.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["time-scale", "boot-number"]);
}

/// The settings give a boot number; the control file moves the box as a
/// second controller, reboots it, makes reads bad, takes the box away and
/// back, and sends a message that is too long, which ends the output.
#[test]
fn the_control_file_drives_the_box_and_the_faults() {
    let dir = state_dir("faults");
    let mut session = start(&dir, "on");
    let first = session.next_where(secs(2.0), |m| input(m, 2).is_some());
    assert_eq!(input(&first.unwrap().message, 2).unwrap().1, Some(1));

    command(&dir, "set 2 phantom on");
    let on = session.next_where(secs(5.0), |m| input(m, 2).is_some_and(|(v, _)| v.phantom));
    assert!(on.is_some());

    command(&dir, "reboot");
    let booted = session.next_where(secs(3.0), |m| {
        input(m, 2).is_some_and(|(_, b)| b == Some(2))
    });
    let (values, _) = input(&booted.unwrap().message, 2).unwrap();
    assert!(values.pad && !values.phantom);

    for (bad, wanted) in [
        (
            "range",
            (|db: f32| (db - 80.0).abs() < 1e-3) as fn(f32) -> bool,
        ),
        ("step", |db: f32| (db - 5.5).abs() < 1e-3),
        ("nan", f32::is_nan),
    ] {
        command(&dir, &format!("bad {bad}"));
        let seen = session.next_where(secs(3.0), |m| {
            input(m, 2).is_some_and(|(v, _)| wanted(v.gain_db))
        });
        assert!(seen.is_some(), "bad {bad}");
    }
    command(&dir, "bad off");

    command(&dir, "away");
    let away = session.next_where(secs(3.0), |m| match m {
        DriverMessage::State(State { inputs, .. }) => inputs.iter().any(|s| s.values.is_none()),
        _ => false,
    });
    assert!(away.is_some());
    command(&dir, "back");
    assert!(
        session
            .next_where(secs(3.0), |m| input(m, 2).is_some())
            .is_some()
    );

    command(&dir, "too-long");
    session.collect(secs(3.0));
    assert!(matches!(session.end(), Some(Error::TooLong(65_537))));
    drop(session);
    let _ = fs::remove_dir_all(dir);
}

/// `silent` makes the driver send nothing more; `stop` makes it exit.
#[test]
fn silent_sends_nothing_and_stop_exits() {
    let dir = state_dir("silent");
    let mut session = start(&dir, "");
    assert!(session.next(secs(2.0)).is_some());
    command(&dir, "silent");
    session.collect(secs(2.0));
    assert!(session.collect(secs(6.0)).is_empty());
    drop(session);
    let _ = fs::remove_dir_all(dir);

    let dir = state_dir("stop");
    let mut session = start(&dir, "off");
    command(&dir, "stop");
    session.collect(secs(3.0));
    assert!(matches!(session.end(), Some(Error::End)));
    session.close().unwrap();
    let _ = fs::remove_dir_all(dir);
}
