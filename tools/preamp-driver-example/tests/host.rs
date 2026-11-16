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

use install::{BoxWrite, SCALE, command, install, target, writes};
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
        let data = std::env::temp_dir().join(format!(
            "lambda-driver-host-{test}-{}",
            uuid::Uuid::now_v7()
        ));
        for (name, _) in packages {
            install(&data, name);
        }
        let mut rig = Self {
            drivers: Some(Drivers::new(&data, SCALE)),
            data,
            preamps,
            settings: Vec::new(),
            show: Vec::new(),
            owners: Vec::new(),
            in_control: true,
        };
        for (name, boot) in packages {
            rig.change(&HostChange::DriverSetting {
                name: (*name).into(),
                key: "time-scale".into(),
                value: SCALE.to_string(),
            });
            rig.change(&HostChange::DriverSetting {
                name: (*name).into(),
                key: "boot-number".into(),
                value: (*boot).into(),
            });
            rig.change(&HostChange::DriverOn {
                name: (*name).into(),
                on: true,
            });
        }
        for (name, _) in packages {
            rig.until(&format!("{name} runs"), |rig| {
                rig.driver(name).state == DriverState::Running
                    && rig.state(&target(name, 15)).is_some()
            });
        }
        rig
    }

    fn drivers(&mut self) -> &mut Drivers {
        self.drivers.as_mut().unwrap()
    }

    fn change(&mut self, change: &HostChange) {
        let mut settings = std::mem::take(&mut self.settings);
        self.drivers().change(&mut settings, change).unwrap();
        self.settings = settings;
    }

    /// One control pass.
    fn pass(&mut self) {
        let now = Instant::now();
        let drivers = self.drivers.as_mut().unwrap();
        drivers.follow(&self.settings, self.in_control, &mut self.preamps, now);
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
        // Stops every driver and waits for its processes.
        drop(self.drivers.take());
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
