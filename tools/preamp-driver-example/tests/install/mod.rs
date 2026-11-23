//! The example driver as a package of a test's data directory, and its
//! files there: the control file and the write log (README.md).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use lambda_model::PreampTarget;
use preamp_driver_example::DEVICE_ID;

/// The program that Cargo built for this crate's tests.
pub const PROGRAM: &str = env!("CARGO_BIN_EXE_preamp-driver-example");

/// The time scale of the driver and of the host's supervisor in a test:
/// 10 s of silence pass in 1 s.
pub const SCALE: u32 = 10;

/// Installs the example as the package `name` in the data directory
/// `data`: its manifest under that name, and its program.
pub fn install(data: &Path, name: &str) {
    let folder = data.join("preamp-drivers").join(name);
    fs::create_dir_all(folder.join("bin")).unwrap();
    let manifest = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("driver.json"))
        .unwrap()
        .replace("\"name\": \"example\"", &format!("\"name\": \"{name}\""));
    fs::write(folder.join("driver.json"), manifest).unwrap();
    fs::copy(PROGRAM, folder.join("bin/preamp-driver-example")).unwrap();
}

/// Input `input` of the simulated box of the package `driver`.
pub fn target(driver: &str, input: u16) -> PreampTarget {
    PreampTarget::Driver {
        driver: driver.into(),
        device: DEVICE_ID.into(),
        input,
    }
}

/// Appends `line` to the control file of the package `driver`.
pub fn command(data: &Path, driver: &str, line: &str) {
    let dir = data.join("preamp-driver-state").join(driver);
    fs::create_dir_all(&dir).unwrap();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("control"))
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// One write that a box took from its driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxWrite {
    /// The driver's process.
    pub pid: u32,
    /// The Unix time, ms.
    pub ms: u128,
    pub input: u16,
    pub gain_db: i32,
    pub pad: bool,
    pub phantom: bool,
}

/// The writes that the box of the package `driver` took, in order.
pub fn writes(data: &Path, driver: &str) -> Vec<BoxWrite> {
    let path = data.join("preamp-driver-state").join(driver).join("writes");
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            let [pid, ms, input, gain, pad, phantom] = words.as_slice() else {
                return None;
            };
            Some(BoxWrite {
                pid: pid.parse().ok()?,
                ms: ms.parse().ok()?,
                input: input.parse().ok()?,
                gain_db: gain.parse().ok()?,
                pad: *pad == "1",
                phantom: *phantom == "1",
            })
        })
        .collect()
}

/// The live processes whose program lies under `data`: the drivers that a
/// test's host started (Linux, from `/proc`).
pub fn processes(data: &Path) -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe.starts_with(data))
        })
        .collect()
}
