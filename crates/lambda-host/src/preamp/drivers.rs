//! The preamp driver packages of the data directory (plan
//! `2026-11-16-lambda-preamp-driver-packages`): which are installed, which
//! run, and the backend of each that runs.
//!
//! A package is a folder `preamp-drivers/<name>/` of the data directory
//! with its manifest (`driver.json`) and its program ([`package`]). The
//! host settings say which drivers are on, each with the hash of its
//! package when the operator turned it on, and its setting values
//! (`HostSettings::drivers`). [`Drivers::follow`] runs on each control
//! pass: it lists the packages again every [`SCAN_EVERY`], starts a
//! [`Supervisor`] for each driver that is on, usable and unchanged, adds
//! its [`DriverBackend`] to [`Preamps`], and stops and removes one that is
//! turned off, removed, changed or given new settings (which start it
//! again). It builds the driver part of the host report.
//!
//! A driver's own files go to `preamp-driver-state/<name>/`, outside the
//! hashed package folder; the hello gives that directory.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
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

fn lock(supervisor: &Mutex<Supervisor>) -> MutexGuard<'_, Supervisor> {
    supervisor.lock().unwrap_or_else(PoisonError::into_inner)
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
}

/// A driver that runs (or starts, or waits to start again).
struct Running {
    name: String,
    supervisor: Arc<Mutex<Supervisor>>,
}

/// The installed driver packages and the drivers that run. Control
/// thread.
pub struct Drivers {
    /// `preamp-drivers/` of the data directory.
    root: PathBuf,
    /// `preamp-driver-state/` of the data directory.
    state_root: PathBuf,
    /// The supervisors' times run this many times faster: for tests.
    scale: u32,
    packages: Vec<Package>,
    scanned: Option<Instant>,
    running: Vec<Running>,
    /// The drivers whose package changed since they were turned on, with
    /// the hash that they were turned on with: off until turned on again.
    changed: Vec<(String, PackageHash)>,
    /// Threads that stop old processes.
    reaping: Vec<JoinHandle<()>>,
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
            root: data.join(PACKAGES_DIR),
            state_root: data.join(STATE_DIR),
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

    /// What a start of `package` with `settings` uses, if it is on.
    fn launch(&self, package: &Package, settings: &[DriverSettings]) -> Option<Launch> {
        let manifest = package.manifest.as_ref().ok()?;
        let entry = settings.iter().find(|entry| entry.name == package.name)?;
        let value = |key: &str| {
            (entry.values.iter())
                .find(|value| value.key == key)
                .map_or_else(String::new, |value| value.value.clone())
        };
        Some(Launch {
            name: package.name.clone(),
            folder: package.folder.clone(),
            run: manifest.run.clone(),
            state_dir: self.state_root.join(&package.name),
            hash: entry.on?,
            settings: (manifest.settings.iter())
                .map(|setting| SettingValue {
                    key: setting.key.clone(),
                    value: value(&setting.key),
                })
                .collect(),
        })
    }

    /// One pass at `now`: lists the packages when due, stops each driver
    /// that must not run, starts each that is on and does not run, and
    /// builds the report. A new backend starts with the role `in_control`.
    pub fn follow(
        &mut self,
        settings: &[DriverSettings],
        in_control: bool,
        preamps: &mut Preamps,
        now: Instant,
    ) {
        if self
            .scanned
            .is_none_or(|at| now.saturating_duration_since(at) >= SCAN_EVERY)
        {
            self.scanned = Some(now);
            self.packages = package::scan(&self.root);
        }
        self.reaping.retain(|thread| !thread.is_finished());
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
                    self.reaping.extend(supervisor.stop());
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
            let supervisor = Arc::new(Mutex::new(Supervisor::start(
                launch, self.scale, in_control, now,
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
    }

    fn build_report(&self, settings: &[DriverSettings], preamps: &Preamps) -> Vec<DriverReport> {
        (self.packages.iter())
            .map(|package| {
                let (title, version) = package.manifest.as_ref().map_or_else(
                    |_| (String::new(), String::new()),
                    |manifest| (manifest.title.clone(), manifest.version.clone()),
                );
                let running = self.running.iter().find(|run| run.name == package.name);
                let (state, starts, dropped) = match (package.unusable(), running) {
                    (Some(why), _) => (DriverState::Unusable(why), 0, 0),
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

    /// The driver part of the host report, as the last pass built it.
    pub fn report(&self) -> &[DriverReport] {
        &self.report
    }

    /// Applies a driver change to the host settings' `drivers`:
    /// `DriverOn` takes the hash of the package as it is now, and
    /// `DriverSetting` sets one text value (an empty one removes it). The
    /// next pass starts, starts again or stops the driver.
    ///
    /// # Errors
    ///
    /// The package is not installed, cannot run here or does not hash; the
    /// key is not in its manifest; the value is longer than 128 bytes; or
    /// `change` is no driver change.
    pub fn change(
        &mut self,
        settings: &mut Vec<DriverSettings>,
        change: &HostChange,
    ) -> Result<(), String> {
        self.packages = package::scan(&self.root);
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
        match change {
            HostChange::DriverOn { on: true, .. } => {
                if let Some(why) = package.unusable() {
                    return Err(why);
                }
                entry.on = Some(package::hash(&package.folder)?);
                // The operator approves the package as it is now, also one
                // that changed back to the hash it had.
                self.changed.retain(|(changed, _)| changed != name);
            }
            HostChange::DriverOn { on: false, .. } => entry.on = None,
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
            }
            _ => {}
        }
        settings.retain(|entry| entry.on.is_some() || !entry.values.is_empty());
        Ok(())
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
            self.reaping.extend(lock(&run.supervisor).stop());
        }
        for thread in self.reaping.drain(..) {
            let _ = thread.join();
        }
    }
}
