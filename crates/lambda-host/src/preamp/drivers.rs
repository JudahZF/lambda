//! The preamp driver packages of the data directory (plan
//! `2026-11-16-lambda-preamp-driver-packages`): which are installed, which
//! run, and the backend of each that runs.
//!
//! A package is a folder `preamp-drivers/<name>/` of the data directory
//! with its manifest (`driver.json`) and its program ([`package`]). The
//! host settings say which drivers are on, each with the hash of its
//! package when the operator turned it on, and its setting values
//! (`HostSettings::drivers`). [`Drivers::follow`] runs on each control
//! pass: it asks for a new list of the packages every [`SCAN_EVERY`],
//! starts a [`Supervisor`] for each driver that is on, usable and
//! unchanged, adds its [`DriverBackend`] to [`Preamps`], and stops and
//! removes one that is turned off, removed, changed or given new settings
//! (which start it again). It builds the driver part of the host report.
//!
//! **No disk I/O on the control thread.** A worker thread lists the
//! packages, reads their manifests and hashes a package that the operator
//! turns on; its results arrive at a later pass. Until the hash of a
//! `DriverOn` arrives, the driver reads "starting"; the hash then goes into
//! the settings, and the host saves them. Each start copies the package
//! to `preamp-driver-run/<name>/` and checks and runs the copy, on the
//! supervisor's start thread ([`package::copy_for_run`]).
//!
//! A driver's own files go to `preamp-driver-state/<name>/`, outside the
//! hashed package folder; the hello gives that directory.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{PreampTarget, PreampValue};
use lambda_preamp_driver::{MAX_TEXT_BYTES, SettingValue};
use lambda_protocol::{
    DriverReport, DriverSettings, DriverState, DriverValue, HostChange, ManifestSetting,
    PackageHash,
};

use super::package::{self, Package};
use super::supervisor::{Launch, Supervisor};
use super::{BackendKey, PreampBackend, PreampInfo, PreampState, Preamps};

/// How often the host lists the packages again.
pub const SCAN_EVERY: Duration = Duration::from_secs(2);

/// The packages folder of the data directory.
pub const PACKAGES_DIR: &str = "preamp-drivers";

/// The folder of the drivers' own files in the data directory.
pub const STATE_DIR: &str = "preamp-driver-state";

/// The folder of the drivers' run copies in the data directory.
pub const RUN_DIR: &str = "preamp-driver-run";

fn lock(supervisor: &Mutex<Supervisor>) -> MutexGuard<'_, Supervisor> {
    supervisor.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A job of the disk worker.
enum Job {
    /// List the packages.
    Scan,
    /// Hash the package `name` in `folder`, for its `DriverOn` `token`.
    Hash {
        name: String,
        folder: PathBuf,
        token: u64,
    },
}

/// What the disk worker hands back.
enum Answer {
    Scanned(Vec<Package>),
    Hashed {
        name: String,
        token: u64,
        hash: Result<PackageHash, String>,
    },
}

/// A validated driver change ready to commit once settings have been saved.
#[derive(Clone, Debug)]
pub enum PendingChange {
    /// Start hashing the package folder for approval.
    Approve {
        /// The package name.
        name: String,
        /// The package folder.
        folder: PathBuf,
    },
    /// Cancel any pending approval or refusal for the package.
    TurnOff {
        /// The package name.
        name: String,
    },
}

/// The thread that does the drivers' disk I/O, off the control thread.
/// It ends when its job queue closes.
struct Worker {
    jobs: Sender<Job>,
    answers: Receiver<Answer>,
}

impl Worker {
    fn start(root: PathBuf) -> Option<Self> {
        let (jobs, queue) = mpsc::channel::<Job>();
        let (give, answers) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("lambda-driver-disk".into())
            .spawn(move || {
                for job in queue {
                    let answer = match job {
                        Job::Scan => Answer::Scanned(package::scan(&root)),
                        Job::Hash {
                            name,
                            folder,
                            token,
                        } => Answer::Hashed {
                            name,
                            token,
                            hash: package::hash(&folder),
                        },
                    };
                    if give.send(answer).is_err() {
                        return;
                    }
                }
            });
        match spawned {
            Ok(_) => Some(Self { jobs, answers }),
            Err(error) => {
                eprintln!("preamp drivers: the disk worker did not start: {error}");
                None
            }
        }
    }
}

/// The preamp backend of one driver: its supervisor, which [`Drivers`]
/// shares.
pub struct DriverBackend(Arc<Mutex<Supervisor>>);

impl PreampBackend for DriverBackend {
    fn targets(&self) -> Vec<PreampInfo> {
        lock(&self.0).targets()
    }

    fn set(&mut self, target: &PreampTarget, value: PreampValue) -> Option<u64> {
        lock(&self.0).set(target, value)
    }

    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)> {
        let mut supervisor = lock(&self.0);
        supervisor.pass(Instant::now());
        supervisor.take_reports()
    }

    fn set_owned(&mut self, targets: &[PreampTarget], in_control: bool) {
        lock(&self.0).set_owned(targets, in_control);
    }

    fn set_named(&mut self, targets: &[PreampTarget]) {
        lock(&self.0).set_named(targets);
    }

    fn void_pending(&mut self) {
        lock(&self.0).void_pending();
    }
}

/// A driver that runs (or starts, or waits to start again).
struct Running {
    name: String,
    supervisor: Arc<Mutex<Supervisor>>,
}

/// The installed driver packages and the drivers that run. Control
/// thread.
pub struct Drivers {
    /// `preamp-driver-state/` of the data directory.
    state_root: PathBuf,
    /// `preamp-driver-run/` of the data directory.
    run_root: PathBuf,
    worker: Option<Worker>,
    /// True while a scan is asked for and not answered.
    scanning: bool,
    /// The drivers turned on whose hash the worker makes, each with the
    /// monotonic token of the newest approval request.
    approving: Vec<(String, u64)>,
    next_approval: u64,
    /// The drivers whose `DriverOn` failed, with the reason.
    refused: Vec<(String, String)>,
    /// The supervisors' times run this many times faster: for tests.
    scale: u32,
    packages: Vec<Package>,
    scanned: Option<Instant>,
    running: Vec<Running>,
    /// The drivers whose package changed since they were turned on, with
    /// the hash that they were turned on with: off until turned on again.
    changed: Vec<(String, PackageHash)>,
    /// Threads that stop old processes, tagged by package name so a
    /// replacement waits until the old process is reaped.
    reaping: Vec<(String, JoinHandle<()>)>,
    report: Vec<DriverReport>,
}

/// The package hash that `settings` turn `name` on with, if it is on.
fn on_hash(settings: &[DriverSettings], name: &str) -> Option<PackageHash> {
    (settings.iter())
        .find(|entry| entry.name == name)
        .and_then(|entry| entry.on)
}

impl Drivers {
    /// The drivers of the data directory `data`. Their times run `scale`
    /// times faster (0 and 1: real time); only tests set it.
    pub fn new(data: &std::path::Path, scale: u32) -> Self {
        Self {
            worker: Worker::start(data.join(PACKAGES_DIR)),
            state_root: data.join(STATE_DIR),
            run_root: data.join(RUN_DIR),
            scanning: false,
            approving: Vec::new(),
            next_approval: 0,
            refused: Vec::new(),
            scale: scale.max(1),
            packages: Vec::new(),
            scanned: None,
            running: Vec::new(),
            changed: Vec::new(),
            reaping: Vec::new(),
            report: Vec::new(),
        }
    }

    /// The installed package `name`.
    fn package(&self, name: &str) -> Option<&Package> {
        self.packages.iter().find(|package| package.name == name)
    }

    /// What a start of `package` with `settings` uses, if it is on. The
    /// executable and setting keys are read from the hash-verified run
    /// copy's manifest at launch time.
    fn launch(&self, package: &Package, settings: &[DriverSettings]) -> Option<Launch> {
        let entry = settings.iter().find(|entry| entry.name == package.name)?;
        let mut values: Vec<SettingValue> = (entry.values.iter())
            .map(|value| SettingValue {
                key: value.key.clone(),
                value: value.value.clone(),
            })
            .collect();
        values.sort_by(|a, b| a.key.cmp(&b.key));
        Some(Launch {
            name: package.name.clone(),
            folder: package.folder.clone(),
            state_dir: self.state_root.join(&package.name),
            run_dir: self.run_root.join(&package.name),
            hash: entry.on?,
            values,
        })
    }

    /// One pass at `now`: takes the worker's answers (a new list of the
    /// packages, the hash of a driver turned on, which goes into
    /// `settings`), asks for a new list when due, stops each driver that
    /// must not run, starts each that is on and does not run, and builds
    /// the report. A new backend starts with the role `in_control`.
    /// Returns true if `settings` changed: the host saves them.
    pub fn follow(
        &mut self,
        settings: &mut Vec<DriverSettings>,
        in_control: bool,
        preamps: &mut Preamps,
        now: Instant,
    ) -> bool {
        let saved = self.take_answers(settings);
        if !self.scanning
            && self
                .scanned
                .is_none_or(|at| now.saturating_duration_since(at) >= SCAN_EVERY)
            && let Some(worker) = &self.worker
        {
            self.scanned = Some(now);
            self.scanning = worker.jobs.send(Job::Scan).is_ok();
        }
        let settings: &[DriverSettings] = settings;
        self.reaping.retain(|(_, thread)| !thread.is_finished());
        self.changed
            .retain(|(name, hash)| on_hash(settings, name) == Some(*hash));
        let mut index = 0;
        while index < self.running.len() {
            let name = self.running[index].name.clone();
            let launch = (self.package(&name))
                .filter(|package| package.unusable().is_none())
                .and_then(|package| self.launch(package, settings));
            let mut supervisor = lock(&self.running[index].supervisor);
            if supervisor.changed() {
                self.changed.push((name.clone(), supervisor.launch().hash));
            }
            match launch {
                Some(launch) if !supervisor.changed() => {
                    if launch != *supervisor.launch() {
                        supervisor.start_again(Some(launch), now);
                    }
                    drop(supervisor);
                    index += 1;
                }
                _ => {
                    for thread in supervisor.stop() {
                        self.reaping.push((name.clone(), thread));
                    }
                    drop(supervisor);
                    self.running.remove(index);
                    preamps.remove_backend(&BackendKey::Driver(name));
                }
            }
        }
        for package in &self.packages {
            let running = self.running.iter().any(|run| run.name == package.name);
            let changed = self.changed.iter().any(|(name, _)| *name == package.name);
            if running || changed || package.unusable().is_some() {
                continue;
            }
            let Some(launch) = self.launch(package, settings) else {
                continue;
            };
            let mut wait_for = Vec::new();
            let mut rest = Vec::new();
            for (name, thread) in self.reaping.drain(..) {
                if name == package.name {
                    wait_for.push(thread);
                } else {
                    rest.push((name, thread));
                }
            }
            self.reaping = rest;
            let supervisor = Arc::new(Mutex::new(Supervisor::start(
                launch, self.scale, in_control, now, wait_for,
            )));
            preamps.add_backend(
                BackendKey::Driver(package.name.clone()),
                Box::new(DriverBackend(Arc::clone(&supervisor))),
            );
            self.running.push(Running {
                name: package.name.clone(),
                supervisor,
            });
        }
        self.report = self.build_report(settings, preamps);
        saved
    }

    /// Takes the answers of the worker. A hash of a driver that is still
    /// being turned on goes into `settings`; returns true then.
    fn take_answers(&mut self, settings: &mut Vec<DriverSettings>) -> bool {
        let mut saved = false;
        let Some(worker) = &self.worker else {
            return false;
        };
        while let Ok(answer) = worker.answers.try_recv() {
            match answer {
                Answer::Scanned(packages) => {
                    self.packages = packages;
                    self.scanning = false;
                }
                Answer::Hashed { name, token, hash } => {
                    let Some(pos) = self
                        .approving
                        .iter()
                        .position(|(other, expected)| *other == name && *expected == token)
                    else {
                        continue;
                    };
                    self.approving.remove(pos);
                    match hash {
                        Ok(hash) => {
                            if !settings.iter().any(|entry| entry.name == name) {
                                settings.push(DriverSettings {
                                    name: name.clone(),
                                    on: None,
                                    values: Vec::new(),
                                });
                            }
                            if let Some(entry) = settings.iter_mut().find(|e| e.name == name) {
                                entry.on = Some(hash);
                                saved = true;
                            }
                            // The operator approves the package as it is
                            // now, also one that changed back to the hash
                            // it had.
                            self.changed.retain(|(changed, _)| *changed != name);
                        }
                        Err(why) => self.refused.push((name, why)),
                    }
                }
            }
        }
        saved
    }

    fn build_report(&self, settings: &[DriverSettings], preamps: &Preamps) -> Vec<DriverReport> {
        (self.packages.iter())
            .map(|package| {
                let (title, version) = package.manifest.as_ref().map_or_else(
                    |_| (String::new(), String::new()),
                    |manifest| (manifest.title.clone(), manifest.version.clone()),
                );
                let running = self.running.iter().find(|run| run.name == package.name);
                let refused = (self.refused.iter()).find(|(name, _)| *name == package.name);
                let (state, starts, dropped) = match (package.unusable(), running) {
                    (Some(why), _) => (DriverState::Unusable(why), 0, 0),
                    (None, None)
                        if self.approving.iter().any(|(name, _)| *name == package.name) =>
                    {
                        (DriverState::Starting, 0, 0)
                    }
                    (None, None) if refused.is_some() => {
                        let why = refused.map(|(_, why)| why.as_str()).unwrap_or_default();
                        (
                            DriverState::Stopped(format!("it was not turned on: {why}")),
                            0,
                            0,
                        )
                    }
                    (None, Some(run)) => {
                        let supervisor = lock(&run.supervisor);
                        let (starts, dropped) = supervisor.counts();
                        (supervisor.state_of(), starts, dropped)
                    }
                    (None, None) if self.changed.iter().any(|(name, _)| *name == package.name) => {
                        (DriverState::Changed, 0, 0)
                    }
                    (None, None) if on_hash(settings, &package.name).is_some() => {
                        (DriverState::Starting, 0, 0)
                    }
                    (None, None) => (DriverState::Off, 0, 0),
                };
                let faults = preamps.driver_faults(&package.name);
                DriverReport {
                    name: package.name.clone(),
                    title,
                    version,
                    state,
                    dropped: dropped + faults.dropped,
                    off_offer: faults.off_offer,
                    starts,
                    bad_offers: faults.bad_offers,
                    settings: (package.manifest.iter())
                        .flat_map(|manifest| &manifest.settings)
                        .map(|setting| ManifestSetting {
                            key: setting.key.clone(),
                            title: setting.title.clone(),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    /// The routes that the running drivers give: where the audio of their
    /// inputs enters this machine.
    pub fn routes(&self) -> Vec<(PreampTarget, lambda_preamp_driver::Route)> {
        (self.running.iter())
            .flat_map(|run| lock(&run.supervisor).routes())
            .collect()
    }

    /// The driver part of the host report, as the last pass built it.
    pub fn report(&self) -> &[DriverReport] {
        &self.report
    }

    /// Validates a driver change and updates the draft `settings`, with no
    /// side effects on `self` and no disk I/O. Returns any follow-up action
    /// for [`Self::commit_changes`] once the whole settings batch validates
    /// and saves.
    ///
    /// # Errors
    ///
    /// The package is not in the last list or cannot run here; the key is
    /// not in its manifest; the value is longer than 128 bytes; the worker
    /// does not run; or `change` is no driver change.
    pub fn validate_change(
        &self,
        settings: &mut Vec<DriverSettings>,
        change: &HostChange,
    ) -> Result<Option<PendingChange>, String> {
        let (HostChange::DriverOn { name, .. } | HostChange::DriverSetting { name, .. }) = change
        else {
            return Err("not a preamp driver change".into());
        };
        let package = (self.package(name))
            .ok_or_else(|| format!("no preamp driver package {name:?} is installed"))?;
        if !settings.iter().any(|entry| entry.name == *name) {
            settings.push(DriverSettings {
                name: name.clone(),
                on: None,
                values: Vec::new(),
            });
        }
        let Some(entry) = settings.iter_mut().find(|entry| entry.name == *name) else {
            return Err("the driver settings did not take the entry".into());
        };
        let pending = match change {
            HostChange::DriverOn { on: true, .. } => {
                if let Some(why) = package.unusable() {
                    return Err(why);
                }
                if self.worker.is_none() {
                    return Err("the drivers' disk worker does not run".into());
                }
                Some(PendingChange::Approve {
                    name: name.clone(),
                    folder: package.folder.clone(),
                })
            }
            HostChange::DriverOn { on: false, .. } => {
                entry.on = None;
                Some(PendingChange::TurnOff { name: name.clone() })
            }
            HostChange::DriverSetting { key, value, .. } => {
                let known = (package.manifest.as_ref()).is_ok_and(|manifest| {
                    manifest.settings.iter().any(|setting| setting.key == *key)
                });
                if !known {
                    return Err(format!("the driver {name} has no setting {key:?}"));
                }
                if value.len() > MAX_TEXT_BYTES {
                    return Err(format!(
                        "a driver setting has at most {MAX_TEXT_BYTES} bytes"
                    ));
                }
                entry.values.retain(|old| old.key != *key);
                if !value.is_empty() {
                    entry.values.push(DriverValue {
                        key: key.clone(),
                        value: value.clone(),
                    });
                }
                None
            }
            _ => None,
        };
        settings.retain(|entry| entry.on.is_some() || !entry.values.is_empty());
        Ok(pending)
    }

    /// Commits validated driver changes after settings have been saved:
    /// queues package hash jobs with fresh approval tokens, or cancels
    /// pending approvals on turn-off.
    pub fn commit_changes(&mut self, changes: Vec<PendingChange>) {
        for change in changes {
            match change {
                PendingChange::Approve { name, folder } => {
                    self.next_approval += 1;
                    let token = self.next_approval;
                    self.refused.retain(|(refused, _)| *refused != name);
                    self.approving.retain(|(approving, _)| *approving != name);
                    let job = Job::Hash {
                        name: name.clone(),
                        folder,
                        token,
                    };
                    if let Some(worker) = &self.worker
                        && worker.jobs.send(job).is_ok()
                    {
                        self.approving.push((name, token));
                    } else {
                        self.refused
                            .push((name, "the drivers' disk worker stopped".into()));
                    }
                }
                PendingChange::TurnOff { name } => {
                    self.approving.retain(|(approving, _)| *approving != name);
                    self.refused.retain(|(refused, _)| *refused != name);
                }
            }
        }
    }

    /// Starts a stopped driver again at `now`, with a fresh count of starts.
    ///
    /// # Errors
    ///
    /// The package is not installed, is not on, or changed since it was
    /// turned on.
    pub fn start_again(
        &mut self,
        settings: &[DriverSettings],
        name: &str,
        now: Instant,
    ) -> Result<(), String> {
        if self.package(name).is_none() {
            return Err(format!("no preamp driver package {name:?} is installed"));
        }
        if self.changed.iter().any(|(changed, _)| changed == name) {
            return Err(format!(
                "the package {name} changed since it was turned on: turn it on again"
            ));
        }
        if on_hash(settings, name).is_none() {
            return Err(format!("the preamp driver {name} is off"));
        }
        if let Some(run) = self.running.iter().find(|run| run.name == name) {
            lock(&run.supervisor).start_again(None, now);
        }
        Ok(())
    }
}

impl Drop for Drivers {
    /// Stops every driver and waits for its processes to end.
    fn drop(&mut self) {
        for run in self.running.drain(..) {
            for thread in lock(&run.supervisor).stop() {
                self.reaping.push((run.name.clone(), thread));
            }
        }
        for (_, thread) in self.reaping.drain(..) {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    /// A data directory with the package `name`: a manifest for this host
    /// and a program file that is no program.
    fn data_with(test: &str, names: &[&str]) -> PathBuf {
        let data =
            std::env::temp_dir().join(format!("lambda-drivers-{test}-{}", uuid::Uuid::now_v7()));
        for name in names {
            let folder = data.join(PACKAGES_DIR).join(name);
            fs::create_dir_all(folder.join("bin")).unwrap();
            let platform = lambda_preamp_driver::Platform::current().unwrap().as_str();
            let manifest = format!(
                r#"{{"name": "{name}", "title": "T", "version": "1", "protocol": 1, "platform": "{platform}", "run": "bin/x"}}"#
            );
            fs::write(folder.join("driver.json"), manifest).unwrap();
            fs::write(folder.join("bin/x"), b"not a program").unwrap();
        }
        data
    }

    fn state_of(drivers: &Drivers, name: &str) -> Option<DriverState> {
        (drivers.report().iter())
            .find(|report| report.name == name)
            .map(|report| report.state.clone())
    }

    /// Passes until `ready`, at most 5 s.
    fn until(
        drivers: &mut Drivers,
        settings: &mut Vec<DriverSettings>,
        mut ready: impl FnMut(&Drivers, &[DriverSettings]) -> bool,
    ) {
        let mut preamps = Preamps::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !ready(drivers, settings) {
            assert!(Instant::now() < end, "timed out");
            drivers.follow(settings, true, &mut preamps, Instant::now());
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Review finding 7: discovery never blocks the control thread and
    /// opens only regular files. A FIFO named `driver.json` with no writer
    /// (an open of it would block) and a manifest over 64 KiB are listed
    /// as unusable with the reason; each pass returns at once.
    #[test]
    fn a_fifo_manifest_does_not_block_the_control_pass() {
        let data = data_with("fifo", &["big", "good"]);
        let fifo = data.join(PACKAGES_DIR).join("fifo");
        fs::create_dir_all(&fifo).unwrap();
        let made = Command::new("mkfifo")
            .arg(fifo.join("driver.json"))
            .status();
        assert!(made.unwrap().success(), "mkfifo");
        let big = data.join(PACKAGES_DIR).join("big/driver.json");
        fs::write(&big, vec![b' '; 70 * 1024]).unwrap();

        let (done, passes) = mpsc::channel();
        let root = data.clone();
        thread::spawn(move || {
            let mut drivers = Drivers::new(&root, 1);
            let mut settings = Vec::new();
            until(&mut drivers, &mut settings, |drivers, _| {
                drivers.report().len() == 3
            });
            let states: Vec<_> = ["big", "fifo", "good"]
                .iter()
                .map(|name| state_of(&drivers, name))
                .collect();
            let _ = done.send(states);
        });
        let states = passes
            .recv_timeout(Duration::from_secs(10))
            .expect("the control pass blocked");
        assert!(
            matches!(&states[0], Some(DriverState::Unusable(why)) if why.contains("64 KiB")),
            "{states:?}"
        );
        assert!(
            matches!(&states[1], Some(DriverState::Unusable(why)) if why.contains("not a regular file")),
            "{states:?}"
        );
        assert_eq!(states[2], Some(DriverState::Off));
        fs::remove_dir_all(data).unwrap();
    }

    /// Review finding 9: `DriverOn` hashes the package on the worker, not
    /// in the change: the change returns at once, also for a package that
    /// does not hash, and the driver reads "starting" until the answer.
    /// A failed hash leaves the driver off with the reason; a good one goes
    /// into the settings (the caller saves them).
    #[test]
    fn turning_a_driver_on_hashes_off_the_control_thread() {
        let data = data_with("on", &["one"]);
        let program = data.join(PACKAGES_DIR).join("one/bin/x");
        let mut drivers = Drivers::new(&data, 1);
        let mut settings = Vec::new();
        until(&mut drivers, &mut settings, |drivers, _| {
            !drivers.report().is_empty()
        });

        fs::set_permissions(&program, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = fs::File::open(&program).is_err();
        let on = HostChange::DriverOn {
            name: "one".into(),
            on: true,
        };
        if unreadable {
            let pending = drivers.validate_change(&mut settings, &on).unwrap();
            drivers.commit_changes(pending.into_iter().collect());
            assert!(
                settings.iter().all(|entry| entry.on.is_none()),
                "no hash yet"
            );
            until(
                &mut drivers,
                &mut settings,
                |drivers, _| matches!(state_of(drivers, "one"), Some(DriverState::Stopped(why)) if why.contains("not turned on")),
            );
            assert!(settings.iter().all(|entry| entry.on.is_none()), "still off");
        }

        fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).unwrap();
        let pending = drivers.validate_change(&mut settings, &on).unwrap();
        drivers.commit_changes(pending.into_iter().collect());
        let mut preamps = Preamps::default();
        drivers.follow(&mut settings, true, &mut preamps, Instant::now());
        let hash = package::hash(&data.join(PACKAGES_DIR).join("one")).unwrap();
        until(&mut drivers, &mut settings, |drivers, settings| {
            let stored = settings.iter().any(|entry| entry.on == Some(hash));
            if !stored {
                assert_eq!(state_of(drivers, "one"), Some(DriverState::Starting));
            }
            stored
        });
        drop(drivers);
        fs::remove_dir_all(data).unwrap();
    }

    /// The package size limit (review finding 8): a package over 128 MiB
    /// does not hash and gets no run copy, with the reason. The file is
    /// sparse: nothing of it is read.
    #[test]
    fn a_package_over_the_size_limit_does_not_hash_or_copy() {
        let data = data_with("size", &["huge"]);
        let folder = data.join(PACKAGES_DIR).join("huge");
        let file = fs::File::create(folder.join("blob")).unwrap();
        file.set_len(package::MAX_PACKAGE_BYTES).unwrap();
        let why = package::hash(&folder).unwrap_err();
        assert!(why.contains("128 MiB"), "{why}");
        let run = data.join(RUN_DIR).join("huge");
        assert!(
            package::copy_for_run(&folder, &run)
                .unwrap_err()
                .contains("128 MiB")
        );
        assert!(!Path::new(&run).exists() || fs::read_dir(&run).unwrap().next().is_none());
        fs::remove_dir_all(data).unwrap();
    }
}
