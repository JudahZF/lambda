//! The host's preamp part and driver supervisor (`lambda_host::preamp`)
//! with the example driver installed as a package in a test's data
//! directory, run as the host runs it: plan
//! `2026-11-16-lambda-preamp-driver-packages`, phase P2, "Done when". The
//! driver and the supervisor run 10 times faster than real time, so 10 s
//! of silence pass in 1 s.

#![allow(clippy::float_cmp, reason = "the box's gains are whole dB")]

mod install;

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use install::{BoxWrite, SCALE, command, install, processes, target, writes};
use lambda_host::preamp::{
    BackendKey, Drivers, FakePreamps, PreampBackend, PreampInfo, PreampState, Preamps,
};
use lambda_model::{IoChannel, Preamp, PreampId, PreampTarget, PreampValue, PreampValues};
use lambda_protocol::{
    BadOffer, DriverReport, DriverSettings, DriverState, HostChange, OfferFault, PreampReport,
};

/// How long a test waits for one condition.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The show's values of a driver preamp: whole dB, pad out, 48 V on.
const SHOW: PreampValues = PreampValues {
    gain_db: 30.0,
    pad: false,
    phantom: true,
    high_pass_hz: None,
};

/// The host's part as the control loop runs it, with the drivers of a
/// test's data directory.
struct Rig {
    data: PathBuf,
    drivers: Option<Drivers>,
    preamps: Preamps,
    settings: Vec<DriverSettings>,
    show: Vec<Preamp>,
    owners: Vec<PreampTarget>,
    in_control: bool,
}

impl Rig {
    /// A data directory with the example installed as each package of
    /// `packages`, each on with the time scale and its `boot-number`, and
    /// running. `preamps` holds the built-in backends.
    fn new(test: &str, packages: &[(&str, &str)], preamps: Preamps) -> Self {
        Self::scaled(test, packages, preamps, SCALE)
    }

    /// [`Rig::new`] with the drivers and the supervisors at `scale`.
    fn scaled(test: &str, packages: &[(&str, &str)], preamps: Preamps, scale: u32) -> Self {
        let mut rig = Self::empty(test, preamps, scale);
        for (name, boot) in packages {
            rig.install(name, &[]);
            rig.configure(name, boot, scale);
            rig.turn_on(name);
        }
        for (name, _) in packages {
            rig.until_running(name);
        }
        rig
    }

    /// A data directory with no package, and drivers at `scale`.
    fn empty(test: &str, preamps: Preamps, scale: u32) -> Self {
        let data = std::env::temp_dir().join(format!(
            "lambda-driver-host-{test}-{}",
            uuid::Uuid::now_v7()
        ));
        fs::create_dir_all(&data).unwrap();
        Self {
            drivers: Some(Drivers::new(&data, scale)),
            data,
            preamps,
            settings: Vec::new(),
            show: Vec::new(),
            owners: Vec::new(),
            in_control: true,
        }
    }

    /// Installs the example as package `name`, with the files `extra`
    /// (name and contents) in the package folder, and waits until the
    /// drivers list it.
    fn install(&mut self, name: &str, extra: &[(&str, &[u8])]) {
        install(&self.data, name);
        for (file, contents) in extra {
            fs::write(self.package(name).join(file), contents).unwrap();
        }
        self.until(&format!("{name} is listed"), |rig| {
            (rig.drivers.as_ref().unwrap().report().iter()).any(|report| report.name == name)
        });
    }

    /// The package folder of `name`.
    fn package(&self, name: &str) -> PathBuf {
        self.data.join("preamp-drivers").join(name)
    }

    /// The time scale and the boot number setting of `name`.
    fn configure(&mut self, name: &str, boot: &str, scale: u32) {
        self.change(&HostChange::DriverSetting {
            name: name.into(),
            key: "time-scale".into(),
            value: scale.to_string(),
        });
        self.change(&HostChange::DriverSetting {
            name: name.into(),
            key: "boot-number".into(),
            value: boot.into(),
        });
    }

    fn turn_on(&mut self, name: &str) {
        self.change(&HostChange::DriverOn {
            name: name.into(),
            on: true,
        });
    }

    /// Passes until `name` runs and reports its last input.
    fn until_running(&mut self, name: &str) {
        self.until(&format!("{name} runs"), |rig| {
            rig.driver(name).state == DriverState::Running && rig.state(&target(name, 15)).is_some()
        });
    }

    fn drivers(&mut self) -> &mut Drivers {
        self.drivers.as_mut().unwrap()
    }

    fn change(&mut self, change: &HostChange) {
        let mut settings = std::mem::take(&mut self.settings);
        let pending = self
            .drivers()
            .validate_change(&mut settings, change)
            .unwrap();
        self.drivers().commit_changes(pending.into_iter().collect());
        self.settings = settings;
    }

    /// One control pass.
    fn pass(&mut self) {
        let now = Instant::now();
        let drivers = self.drivers.as_mut().unwrap();
        drivers.follow(&mut self.settings, self.in_control, &mut self.preamps, now);
        (self.preamps).follow(&self.show, &self.owners, self.in_control, now);
    }

    /// Passes every 5 ms until `ready`. Panics after [`TIMEOUT`].
    fn until(&mut self, what: &str, mut ready: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + TIMEOUT;
        loop {
            self.pass();
            if ready(self) {
                return;
            }
            assert!(Instant::now() < end, "timed out: {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Passes every 5 ms for `time`.
    fn run_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.pass();
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn report(&self, target: &PreampTarget) -> Option<&PreampReport> {
        (self.preamps.report().iter()).find(|report| report.target == *target)
    }

    fn state(&self, target: &PreampTarget) -> Option<PreampValues> {
        self.report(target).and_then(|report| report.state)
    }

    fn driver(&self, name: &str) -> DriverReport {
        (self.drivers.as_ref().unwrap().report().iter())
            .find(|report| report.name == name)
            .cloned()
            .unwrap()
    }

    fn command(&self, driver: &str, line: &str) {
        command(&self.data, driver, line);
    }

    fn writes(&self, driver: &str) -> Vec<BoxWrite> {
        writes(&self.data, driver)
    }

    /// A show preamp on `target` with `values`, linked to `input`.
    fn add(&mut self, target: PreampTarget, values: PreampValues, input: u16) {
        self.show.push(Preamp {
            id: PreampId::generate(),
            target,
            values,
            link: vec![IoChannel(input)],
        });
    }

    fn set_show(&mut self, target: &PreampTarget, values: PreampValues) {
        let preamp = (self.show.iter_mut())
            .find(|preamp| preamp.target == *target)
            .unwrap();
        preamp.values = values;
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Stops every driver and waits for its processes. A process that a
        // failed test left is killed.
        drop(self.drivers.take());
        for pid in processes(&self.data) {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
        let _ = fs::remove_dir_all(&self.data);
    }
}

/// True while process `pid` exists.
fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Section 04, ownership, phantom, order and compensation with a driver
/// target. The engine that follows owns the target and writes nothing,
/// also for an operator's 48 V. In control: a target that this engine
/// does not own gets nothing; an owned one gets the show's gain and pad
/// and never 48 V from a show load; the change that lowers the level goes
/// first both ways; the operator's own action switches 48 V. A gain change
/// by another controller shows as the box's true gain, with no offset.
#[test]
fn the_rules_hold_for_a_driver_target_in_control_and_following() {
    let mut rig = Rig::new("rules", &[("example", "")], Preamps::default());
    let (owned, other) = (target("example", 0), target("example", 1));
    rig.add(owned.clone(), SHOW, 0);
    rig.add(other.clone(), SHOW, 1);
    rig.owners = vec![owned.clone(), other.clone()];

    rig.in_control = false;
    rig.preamps.phantom_action(owned.clone(), true);
    rig.run_for(Duration::from_millis(600));
    assert_eq!(
        rig.writes("example"),
        [],
        "the follower's driver writes nothing"
    );
    assert!(!rig.report(&owned).unwrap().owner);
    assert_eq!(
        rig.report(&owned).unwrap().inputs,
        [IoChannel(0)],
        "the link"
    );
    assert_eq!(
        rig.report(&owned).unwrap().name,
        "Simulated DT · In 1",
        "the box and the input, not the driver's title"
    );
    let keys: Vec<(String, String)> = (rig.driver("example").settings.into_iter())
        .map(|setting| (setting.key, setting.title))
        .collect();
    assert_eq!(
        keys,
        [
            (
                "time-scale".into(),
                "Time scale, for tests (empty: 1)".into()
            ),
            (
                "boot-number".into(),
                "Boot number, for tests (on or off)".into()
            ),
        ],
        "the manifest's settings, for a field before a value is stored"
    );

    rig.in_control = true;
    rig.owners = vec![owned.clone()];
    rig.until("the show's gain", |rig| {
        rig.state(&owned).is_some_and(|state| state.gain_db == 30.0)
    });
    rig.run_for(Duration::from_millis(400));
    let report = rig.report(&owned).unwrap();
    assert!(report.owner);
    assert!(
        !report.state.unwrap().phantom,
        "a show load switches no 48 V"
    );
    assert_eq!(report.phantom_differs, Some(true));
    assert!(rig.writes("example").iter().all(|write| write.input == 0));

    rig.command("example", "set 1 gain 40");
    rig.until("the other controller's gain", |rig| {
        rig.state(&other).is_some_and(|state| state.gain_db == 40.0)
    });
    assert_eq!(rig.preamps.compensation(0, 0), None, "no offset");

    // Pad in; then gain down and pad out; then pad in and gain up.
    let before = rig.writes("example").len();
    for (gain_db, pad) in [(30.0, true), (10.0, false), (30.0, true)] {
        let values = PreampValues {
            gain_db,
            pad,
            phantom: false,
            high_pass_hz: None,
        };
        rig.set_show(
            &owned,
            PreampValues {
                phantom: true,
                ..values
            },
        );
        rig.until("the new values", |rig| rig.state(&owned) == Some(values));
    }
    let order: Vec<(i32, bool)> = (rig.writes("example").split_off(before).into_iter())
        .map(|write| (write.gain_db, write.pad))
        .collect();
    assert_eq!(
        order,
        [(30, true), (10, true), (10, false), (10, true), (30, true)],
        "gain down before pad out, pad in before gain up"
    );

    rig.preamps.phantom_action(owned.clone(), true);
    rig.until("the operator's 48 V", |rig| {
        rig.state(&owned).is_some_and(|state| state.phantom)
    });
    assert_eq!(rig.report(&owned).unwrap().phantom_differs, None);
}

/// Section 04, order (new): after a pad change that the box confirmed,
/// the change that raises the level waits the offer's 100 ms.
#[test]
fn the_raising_change_waits_for_the_pads_settle_time() {
    let mut rig = Rig::new("settle", &[("example", "")], Preamps::default());
    let input = target("example", 0);
    let start = PreampValues {
        gain_db: 40.0,
        pad: false,
        phantom: false,
        high_pass_hz: None,
    };
    rig.add(input.clone(), start, 0);
    rig.owners = vec![input.clone()];
    rig.until("the start", |rig| rig.state(&input) == Some(start));
    let before = rig.writes("example").len();
    let end = PreampValues {
        gain_db: 50.0,
        pad: true,
        ..start
    };
    rig.set_show(&input, end);
    rig.until("the end", |rig| rig.state(&input) == Some(end));
    let writes = rig.writes("example").split_off(before);
    let [pad, gain] = writes.as_slice() else {
        panic!("two writes: {writes:?}");
    };
    assert_eq!((pad.gain_db, pad.pad), (40, true), "pad in first");
    assert_eq!((gain.gain_db, gain.pad), (50, true));
    assert!(
        gain.ms - pad.ms >= 100,
        "the gain waited {} ms after the pad",
        gain.ms - pad.ms
    );
}

/// Section 04, a driver that stops: its inputs read Offline, it starts
/// again with a back-off, and the host switches no 48 V on the box that
/// it finds then (no boot number: it may be the same box); gain and pad
/// follow the show.
#[test]
fn a_driver_that_stops_reads_offline_comes_back_and_gets_no_phantom() {
    let mut rig = Rig::new("stops", &[("example", "")], Preamps::default());
    let input = target("example", 0);
    rig.add(input.clone(), SHOW, 0);
    rig.owners = vec![input.clone()];
    rig.until("the gain", |rig| {
        rig.state(&input).is_some_and(|state| state.gain_db == 30.0)
    });
    rig.preamps.phantom_action(input.clone(), true);
    rig.until("48 V on", |rig| {
        rig.state(&input).is_some_and(|state| state.phantom)
    });
    let old = rig.writes("example").last().unwrap().pid;

    rig.command("example", "stop");
    rig.until("Offline", |rig| rig.state(&input).is_none());
    rig.until("back", |rig| {
        rig.driver("example").starts == 2 && rig.state(&input).is_some()
    });
    rig.until("the gain again", |rig| {
        rig.state(&input).is_some_and(|state| state.gain_db == 30.0)
    });
    rig.run_for(Duration::from_millis(500));
    let new: Vec<BoxWrite> = (rig.writes("example").into_iter())
        .filter(|write| write.pid != old)
        .collect();
    assert!(!new.is_empty(), "gain and pad follow the show");
    assert!(new.iter().all(|write| !write.phantom), "no 48 V");
    assert_eq!(rig.report(&input).unwrap().phantom_differs, Some(true));
    assert!(!alive(old));
}

/// Section 04, phantom: a box with a boot number that boots gets its
/// confirmed values again, 48 V last; a box without one gets gain and
/// pad, and no 48 V.
#[test]
fn a_box_that_boots_gets_phantom_again_only_with_a_boot_number() {
    let mut rig = Rig::new(
        "boots",
        &[("example", "on"), ("plain", "off")],
        Preamps::default(),
    );
    let (counted, plain) = (target("example", 0), target("plain", 0));
    rig.add(counted.clone(), SHOW, 0);
    rig.add(plain.clone(), SHOW, 1);
    rig.owners = vec![counted.clone(), plain.clone()];
    for input in [&counted, &plain] {
        rig.until("the gain", |rig| {
            rig.state(input).is_some_and(|state| state.gain_db == 30.0)
        });
        rig.preamps.phantom_action(input.clone(), true);
        rig.until("48 V on", |rig| {
            rig.state(input).is_some_and(|state| state.phantom)
        });
    }
    let before = (rig.writes("example").len(), rig.writes("plain").len());
    rig.command("example", "reboot");
    rig.command("plain", "reboot");
    rig.until("the counted box's values again", |rig| {
        rig.writes("example").len() >= before.0 + 3 && rig.state(&counted) == Some(SHOW)
    });
    rig.until("the plain box's gain and pad again", |rig| {
        rig.writes("plain").len() >= before.1 + 2
            && rig.state(&plain)
                == Some(PreampValues {
                    phantom: false,
                    ..SHOW
                })
    });
    rig.run_for(Duration::from_millis(500));

    let again = rig.writes("example").split_off(before.0);
    let (last, first) = again.split_last().unwrap();
    assert!(last.phantom, "48 V last: {again:?}");
    assert!(first.iter().all(|write| !write.phantom));
    assert_eq!((last.gain_db, last.pad), (30, false));
    let plain_writes = rig.writes("plain").split_off(before.1);
    assert!(!plain_writes.is_empty());
    assert!(plain_writes.iter().all(|write| !write.phantom), "no 48 V");
    assert_eq!(rig.report(&plain).unwrap().phantom_differs, Some(true));
}

/// Section 04, limits: a message over 64 KiB stops the driver with the
/// reason, and it starts again. (The flood of states is the reader's unit
/// test: `the_reader_keeps_the_newest_state_of_each_input_and_the_limits`.)
#[test]
fn a_too_long_message_stops_the_driver_with_the_reason() {
    let mut rig = Rig::new("too-long", &[("example", "")], Preamps::default());
    rig.command("example", "too-long");
    rig.until("stopped", |rig| {
        matches!(&rig.driver("example").state, DriverState::Stopped(reason)
            if reason.contains("65537 bytes"))
    });
    assert_eq!(rig.state(&target("example", 0)), None, "Offline");
    rig.until("running again", |rig| {
        let report = rig.driver("example");
        report.state == DriverState::Running && report.starts == 2
    });
}

/// Section 04, trust: a file of the package that changes turns the driver
/// off at its next start, after a fault and after a new setting; its
/// inputs go, and `StartDriver` is refused until it is turned on again,
/// also when the package is back as it was.
#[test]
fn a_changed_package_is_off_at_its_next_start() {
    let mut rig = Rig::new("changed", &[("example", "")], Preamps::default());
    let folder = rig.data.join("preamp-drivers/example");
    fs::write(folder.join("notes.txt"), "changed").unwrap();
    rig.run_for(Duration::from_millis(300));
    assert_eq!(
        rig.driver("example").state,
        DriverState::Running,
        "no start yet"
    );

    rig.command("example", "stop");
    rig.until("changed", |rig| {
        rig.driver("example").state == DriverState::Changed
    });
    rig.run_for(Duration::from_millis(300));
    assert_eq!(rig.driver("example").state, DriverState::Changed);
    assert!(rig.report(&target("example", 0)).is_none());
    let settings = rig.settings.clone();
    assert!(
        (rig.drivers())
            .start_again(&settings, "example", Instant::now())
            .is_err()
    );

    // Back as it was: the old hash, which the operator approves again.
    fs::remove_file(folder.join("notes.txt")).unwrap();
    rig.change(&HostChange::DriverOn {
        name: "example".into(),
        on: true,
    });
    rig.until("on again", |rig| {
        rig.driver("example").state == DriverState::Running
    });
    fs::write(folder.join("notes.txt"), "changed again").unwrap();
    rig.change(&HostChange::DriverSetting {
        name: "example".into(),
        key: "boot-number".into(),
        value: "on".into(),
    });
    rig.until("changed at the start for the setting", |rig| {
        rig.driver("example").state == DriverState::Changed
    });
}

/// Section 04, a driver that is silent: its inputs read Offline after the
/// silence time, it is stopped and started again, and a set that waited
/// in its pipe is never written: the box gets the value only from the
/// new process.
#[test]
fn a_silent_driver_is_stopped_and_what_waited_is_never_written() {
    let mut rig = Rig::new("silent", &[("example", "")], Preamps::default());
    let input = target("example", 0);
    rig.add(input.clone(), SHOW, 0);
    rig.owners = vec![input.clone()];
    rig.until("the gain", |rig| {
        rig.state(&input).is_some_and(|state| state.gain_db == 30.0)
    });
    let old = rig.writes("example").last().unwrap().pid;
    rig.command("example", "silent");
    // The driver reads its control file about every 100 ms.
    rig.run_for(Duration::from_millis(300));
    rig.set_show(
        &input,
        PreampValues {
            gain_db: 45.0,
            ..SHOW
        },
    );
    let silent = Instant::now();
    rig.until("Offline", |rig| rig.state(&input).is_none());
    assert!(
        silent.elapsed() >= Duration::from_millis(500),
        "not before its time"
    );
    rig.until("the new process writes the value", |rig| {
        rig.state(&input).is_some_and(|state| state.gain_db == 45.0)
    });
    assert_eq!(rig.driver("example").starts, 2);
    let writes = rig.writes("example");
    assert!(
        (writes.iter()).all(|write| write.pid != old || write.gain_db != 45),
        "the old process wrote nothing of what waited: {writes:?}"
    );
    rig.until("the old process is gone", |_| !alive(old));
}

/// Section 04, range and offers (new): a gain in range that is not an
/// offered value shows as the box reports it and is counted; an input
/// whose offer is refused is listed with its fault and takes no value.
#[test]
fn a_gain_off_the_offer_is_counted_and_a_bad_offer_is_listed() {
    let mut rig = Rig::new("offers", &[("example", "")], Preamps::default());
    let (stepped, refused) = (target("example", 0), target("example", 1));
    rig.add(refused.clone(), SHOW, 1);
    rig.command("example", "bad step");
    rig.until("20.5 dB", |rig| {
        rig.state(&stepped)
            .is_some_and(|state| state.gain_db == 20.5)
    });
    rig.until("counted", |rig| rig.driver("example").off_offer > 0);
    let before = rig.writes("example").len();
    rig.command("example", "bad offer");
    rig.until("listed", |rig| {
        rig.driver("example").bad_offers
            == [BadOffer {
                device: preamp_driver_example::DEVICE_ID.into(),
                input: 1,
                fault: OfferFault::NotFinite,
            }]
    });
    assert!(rig.report(&refused).is_none());
    rig.owners = vec![refused.clone()];
    rig.run_for(Duration::from_millis(500));
    assert_eq!(rig.writes("example").len(), before, "no value for it");
}

/// A built-in backend that stands in for the Phonon draft: one Tunnel
/// target.
struct TunnelStandIn;

impl PreampBackend for TunnelStandIn {
    fn targets(&self) -> Vec<PreampInfo> {
        vec![PreampInfo {
            target: PreampTarget::Tunnel {
                endpoint: [6; 16],
                input: 0,
            },
            name: "Phonon · In 1".into(),
            inputs: vec![IoChannel(9)],
            offer: lambda_protocol::PreampOffer {
                gain: Vec::new(),
                pad: true,
                phantom: true,
                high_pass: None,
                pad_settle_ms: 0,
            },
        }]
    }

    fn set(&mut self, _target: &PreampTarget, _value: PreampValue) -> Option<u64> {
        None
    }

    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)> {
        Vec::new()
    }
}

/// Plan P2: two drivers, the fake device and the Phonon draft's backend
/// (a stand-in here: the real one needs a Tunnel device) run in one host,
/// and removing the Phonon draft's backend leaves the drivers' inputs and
/// states as they are.
#[test]
fn drivers_the_fake_and_the_phonon_draft_run_together_and_one_goes_alone() {
    let fake = FakePreamps::new(2);
    let preamps = Preamps::new(vec![
        (BackendKey::Fake, Box::new(fake)),
        (BackendKey::PhononDraft, Box::new(TunnelStandIn)),
    ]);
    let mut rig = Rig::new("together", &[("example", ""), ("spare", "")], preamps);
    rig.add(target("spare", 3), SHOW, 4);
    let drivers = |rig: &Rig| -> Vec<PreampReport> {
        (rig.preamps.report().iter())
            .filter(|report| matches!(report.target, PreampTarget::Driver { .. }))
            .cloned()
            .collect()
    };
    rig.run_for(Duration::from_millis(200));
    assert_eq!(rig.preamps.report().len(), 2 + 1 + 16 + 16);
    let before = drivers(&rig);
    assert!(before.iter().all(|report| report.state.is_some()));

    assert!(rig.preamps.remove_backend(&BackendKey::PhononDraft));
    rig.run_for(Duration::from_millis(300));
    assert_eq!(rig.preamps.report().len(), 2 + 16 + 16);
    assert_eq!(drivers(&rig), before, "the drivers' inputs and states stay");
    assert!(rig.preamps.has_backend(&BackendKey::Fake));
    for name in ["example", "spare"] {
        let report = rig.driver(name);
        assert_eq!((report.state, report.starts), (DriverState::Running, 1));
    }
}

/// Section 04, a driver that stops: after 5 starts in a minute it stays
/// stopped with the reason, and `StartDriver` starts it again with a fresh
/// count.
#[test]
fn after_five_starts_in_a_minute_a_driver_stays_stopped_until_it_is_started() {
    let mut rig = Rig::new("limit", &[("example", "")], Preamps::default());
    for starts in 1..=5 {
        rig.until("running", |rig| {
            let report = rig.driver("example");
            report.state == DriverState::Running && report.starts == starts
        });
        rig.command("example", "stop");
        if starts < 5 {
            rig.until("stopped", |rig| {
                rig.driver("example").state != DriverState::Running
            });
        }
    }
    rig.until("stopped for good", |rig| {
        matches!(&rig.driver("example").state, DriverState::Stopped(reason)
            if reason.contains("stays stopped"))
    });
    rig.run_for(Duration::from_millis(1500));
    assert_eq!(rig.driver("example").starts, 5, "no sixth start");
    assert_eq!(rig.state(&target("example", 0)), None, "Offline");
    let settings = rig.settings.clone();
    (rig.drivers())
        .start_again(&settings, "example", Instant::now())
        .unwrap();
    rig.until("running again", |rig| {
        let report = rig.driver("example");
        report.state == DriverState::Running && report.starts == 6
    });
}

/// Review finding 1, through the example's process at real time: an
/// operator's 48 V off right after a 48 V on was written, inside the box's
/// 2 s mute. The state then still shows 48 V off, but it is older than the
/// off: the host shows the off "not confirmed" until a state after it
/// shows it, and the off ends written: the box ends off, confirmed.
#[test]
fn an_early_phantom_off_ends_written_and_is_confirmed_only_then() {
    let mut rig = Rig::scaled("early-off", &[("example", "")], Preamps::default(), 1);
    let input = target("example", 0);
    let off = PreampValues {
        phantom: false,
        ..SHOW
    };
    rig.add(input.clone(), off, 0);
    rig.owners = vec![input.clone()];
    rig.until("the show's gain", |rig| rig.state(&input) == Some(off));
    let before = rig.writes("example").len();
    rig.set_show(&input, SHOW);
    rig.preamps.phantom_action(input.clone(), true);
    rig.until("48 V on is written", |rig| {
        rig.writes("example")[before..].iter().any(|w| w.phantom)
    });
    rig.set_show(&input, off);
    rig.preamps.phantom_action(input.clone(), false);
    rig.run_for(Duration::from_millis(1300));
    let report = rig.report(&input).unwrap();
    assert!(
        !report.state.unwrap().phantom,
        "the box reads its old record during the mute"
    );
    assert_eq!(
        report.unconfirmed,
        [PreampValue::Phantom(false)],
        "a state older than the off does not confirm it"
    );
    rig.until("48 V off, confirmed", |rig| {
        let report = rig.report(&input).unwrap();
        report.state == Some(off) && report.unconfirmed.is_empty()
    });
    let last = *rig.writes("example").last().unwrap();
    assert!(!last.phantom, "the last write is 48 V off");
    rig.run_for(Duration::from_millis(500));
    assert_eq!(rig.state(&input), Some(off));
}

/// Review finding 2, through the example's process at real time: pad in
/// is written and still mutes, so the state shows pad out; the show
/// changes to pad out and a lower gain. Gain down reaches the box before
/// pad out: the level never rises before it falls.
#[test]
fn a_replacement_pad_out_reaches_the_box_after_the_lower_gain() {
    let mut rig = Rig::scaled("pad-order", &[("example", "")], Preamps::default(), 1);
    let input = target("example", 0);
    let at = |gain_db, pad| PreampValues {
        gain_db,
        pad,
        phantom: false,
        high_pass_hz: None,
    };
    rig.add(input.clone(), at(30.0, false), 0);
    rig.owners = vec![input.clone()];
    rig.until("the start", |rig| {
        rig.state(&input) == Some(at(30.0, false))
    });
    let before = rig.writes("example").len();
    rig.set_show(&input, at(30.0, true));
    rig.until("pad in is written", |rig| {
        rig.writes("example")[before..].iter().any(|w| w.pad)
    });
    rig.set_show(&input, at(20.0, false));
    rig.until("the end", |rig| rig.state(&input) == Some(at(20.0, false)));
    let order: Vec<(i32, bool)> = (rig.writes("example").split_off(before).into_iter())
        .map(|write| (write.gain_db, write.pad))
        .collect();
    assert_eq!(
        order,
        [(30, true), (20, true), (20, false)],
        "gain down, then pad out"
    );
}

/// Review finding 6: a started process is always stopped and reaped, also
/// when the driver is turned off, gets a new setting, or goes with the host
/// while its start is under way. The example is told to ignore a closed
/// input (the stay file in its package), so only a kill ends it.
#[test]
fn a_process_whose_start_is_abandoned_is_stopped() {
    let mut rig = Rig::empty("abandoned", Preamps::default(), SCALE);
    rig.install("example", &[(preamp_driver_example::STAY_FILE, b"")]);
    rig.configure("example", "", SCALE);
    // Turns the driver on and waits, with no pass, until its start thread
    // has started the process: the supervisor has not taken it yet.
    let started = |rig: &mut Rig, count: usize| {
        rig.until("the hash is stored", |rig| {
            rig.settings.iter().any(|entry| entry.on.is_some())
        });
        let end = Instant::now() + TIMEOUT;
        while processes(&rig.data).len() < count {
            assert!(Instant::now() < end, "the process did not start");
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(100));
    };
    let gone = |rig: &Rig| {
        let end = Instant::now() + Duration::from_secs(5);
        while !processes(&rig.data).is_empty() {
            assert!(
                Instant::now() < end,
                "a driver process was left: {:?}",
                processes(&rig.data)
            );
            thread::sleep(Duration::from_millis(10));
        }
    };

    rig.turn_on("example");
    started(&mut rig, 1);
    rig.change(&HostChange::DriverOn {
        name: "example".into(),
        on: false,
    });
    rig.pass();
    gone(&rig);

    rig.turn_on("example");
    started(&mut rig, 1);
    rig.change(&HostChange::DriverSetting {
        name: "example".into(),
        key: "boot-number".into(),
        value: "on".into(),
    });
    rig.until_running("example");
    rig.until("only the new start runs", |rig| {
        processes(&rig.data).len() == 1
    });

    // A new setting starts it again; the host goes while that start is
    // under way.
    let old = processes(&rig.data);
    rig.change(&HostChange::DriverSetting {
        name: "example".into(),
        key: "boot-number".into(),
        value: "off".into(),
    });
    rig.pass();
    let end = Instant::now() + TIMEOUT;
    while !processes(&rig.data).iter().any(|pid| !old.contains(pid)) {
        assert!(Instant::now() < end, "the new start did not start");
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(100));
    drop(rig.drivers.take());
    assert_eq!(
        processes(&rig.data),
        Vec::<u32>::new(),
        "the host that goes leaves none"
    );
}

/// Review finding 8: the host runs a private copy of the package, made
/// and hashed at each start, from its run directory, not from the package
/// folder; a start removes the older copy; a program that is replaced in
/// the package after the operator's approval never runs.
#[test]
fn the_driver_runs_from_a_checked_copy_of_its_package() {
    let mut rig = Rig::new("copy", &[("example", "")], Preamps::default());
    let run_dir = rig.data.join("preamp-driver-run/example");
    let copies = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .map(|list| list.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default()
    };
    let [pid] = processes(&rig.data)[..] else {
        panic!("one process: {:?}", processes(&rig.data));
    };
    let exe = fs::read_link(format!("/proc/{pid}/exe")).unwrap();
    let first = copies(&run_dir);
    assert_eq!(first.len(), 1);
    assert!(exe.starts_with(&first[0]), "{exe:?} is in the copy");
    let program = rig.package("example").join("bin/preamp-driver-example");
    assert_eq!(fs::read(&exe).unwrap(), fs::read(&program).unwrap());

    rig.command("example", "stop");
    rig.until("started again", |rig| {
        let report = rig.driver("example");
        report.starts == 2 && report.state == DriverState::Running
    });
    let second = copies(&run_dir);
    assert_eq!(second.len(), 1, "the old copy is gone");
    assert_ne!(second, first);

    fs::write(&program, b"#!/bin/sh\nsleep 100\n").unwrap();
    rig.command("example", "stop");
    rig.until("changed", |rig| {
        rig.driver("example").state == DriverState::Changed
    });
    assert_eq!(
        processes(&rig.data),
        Vec::<u32>::new(),
        "the new program never ran"
    );
    assert_eq!(
        copies(&run_dir),
        Vec::<PathBuf>::new(),
        "its copy is removed"
    );
}

/// Review finding 11: at most 64 boxes for a driver in total, across its
/// processes. A faulty driver that gives new device IDs at each start
/// does not pile them up: a start forgets the boxes that the show does not
/// name, and boxes past 64 are left out and counted.
#[test]
fn a_driver_that_gives_new_device_ids_at_each_start_keeps_at_most_64_boxes() {
    let mut rig = Rig::new("boxes", &[("example", "")], Preamps::default());
    let boxes = |rig: &Rig| -> Vec<String> {
        let mut ids: Vec<String> = (rig.preamps.report().iter())
            .filter_map(|report| match &report.target {
                PreampTarget::Driver { device, .. } => Some(device.clone()),
                _ => None,
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids
    };
    rig.command("example", "boxes 40");
    rig.until("41 boxes", |rig| boxes(rig).len() == 41);
    let named: Vec<String> = (boxes(&rig).into_iter())
        .filter(|id| id != preamp_driver_example::DEVICE_ID)
        .take(30)
        .collect();
    for (id, input) in named.iter().zip(100..) {
        let target = PreampTarget::Driver {
            driver: "example".into(),
            device: id.clone(),
            input: 0,
        };
        rig.add(target, SHOW, input);
    }
    rig.run_for(Duration::from_millis(200));
    let dropped = rig.driver("example").dropped;
    rig.command("example", "stop");
    rig.until("started again", |rig| {
        let report = rig.driver("example");
        report.starts == 2 && report.state == DriverState::Running
    });
    rig.command("example", "boxes 40");
    rig.until("the limit", |rig| {
        boxes(rig).len() == 64 && rig.driver("example").dropped >= dropped + 7
    });
    let now = boxes(&rig);
    assert!(
        named.iter().all(|id| now.contains(id)),
        "the named boxes stay"
    );
    rig.run_for(Duration::from_millis(500));
    assert_eq!(boxes(&rig).len(), 64);
}
