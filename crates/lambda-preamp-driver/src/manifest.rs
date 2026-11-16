//! The manifest of a package: `driver.json` in the package folder. CDDL
//! `manifest`.

use std::fmt;
use std::path::{Component, Path};

use serde::Deserialize;

use crate::message::MAX_TEXT_BYTES;

/// The file name of the manifest in a package folder.
pub const MANIFEST_FILE: &str = "driver.json";
/// The most bytes of a package name.
pub const MAX_NAME_BYTES: usize = 32;
/// The most settings of one driver.
pub const MAX_SETTINGS: usize = 16;

/// A package manifest. Keys that this crate does not know are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// The identity: lower-case letters, digits and hyphens, at most
    /// [`MAX_NAME_BYTES`]. The show names a driver by it.
    pub name: String,
    /// The display name.
    pub title: String,
    /// The version.
    pub version: String,
    /// The protocol number of the driver.
    pub protocol: u32,
    /// The platform of its native code.
    pub platform: Platform,
    /// The program, relative to the package folder and inside it.
    pub run: String,
    /// The text settings that the driver needs before it can find its
    /// boxes. Absent: none.
    #[serde(default)]
    pub settings: Vec<Setting>,
}

/// One text setting of a driver.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Setting {
    /// The key, as the host hello gives it.
    pub key: String,
    /// The label of its text field in Setup.
    pub title: String,
}

/// The platform of a package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
pub enum Platform {
    /// `linux-x86_64`.
    #[serde(rename = "linux-x86_64")]
    LinuxX86_64,
    /// `linux-aarch64`.
    #[serde(rename = "linux-aarch64")]
    LinuxAarch64,
    /// `macos-aarch64`.
    #[serde(rename = "macos-aarch64")]
    MacosAarch64,
    /// `macos-x86_64`.
    #[serde(rename = "macos-x86_64")]
    MacosX86_64,
}

impl Platform {
    /// The platform that this program runs on, if it is one of the four.
    pub fn current() -> Option<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Some(Self::LinuxX86_64),
            ("linux", "aarch64") => Some(Self::LinuxAarch64),
            ("macos", "aarch64") => Some(Self::MacosAarch64),
            ("macos", "x86_64") => Some(Self::MacosX86_64),
            _ => None,
        }
    }

    /// The name, as in the manifest.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxAarch64 => "linux-aarch64",
            Self::MacosAarch64 => "macos-aarch64",
            Self::MacosX86_64 => "macos-x86_64",
        }
    }
}

/// Why a manifest is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// Not JSON, a key is missing, or a value has the wrong type or an
    /// unknown platform.
    Json(String),
    /// The name is empty, too long, or has a character other than a
    /// lower-case letter, a digit or a hyphen.
    Name,
    /// A title, version or setting text is empty where it must not be, or
    /// longer than [`MAX_TEXT_BYTES`]: the field.
    Text(&'static str),
    /// The `run` path is empty, absolute, or leaves the package folder.
    Run,
    /// More than [`MAX_SETTINGS`] settings, or a key twice.
    Settings,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(why) => write!(f, "the manifest is not valid: {why}"),
            Self::Name => write!(
                f,
                "the name must be 1 to {MAX_NAME_BYTES} lower-case letters, digits and hyphens"
            ),
            Self::Text(field) => write!(f, "the {field} must have 1 to {MAX_TEXT_BYTES} bytes"),
            Self::Run => write!(f, "the run path must be a relative path inside the package"),
            Self::Settings => write!(
                f,
                "the settings must be at most {MAX_SETTINGS}, each key once"
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    /// Reads and checks a manifest.
    ///
    /// # Errors
    ///
    /// The first [`ManifestError`] that the manifest has.
    pub fn parse(json: &str) -> Result<Self, ManifestError> {
        let manifest: Self =
            serde_json::from_str(json).map_err(|error| ManifestError::Json(error.to_string()))?;
        manifest.check()?;
        Ok(manifest)
    }

    fn check(&self) -> Result<(), ManifestError> {
        let name = &self.name;
        if name.is_empty()
            || name.len() > MAX_NAME_BYTES
            || !(name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(ManifestError::Name);
        }
        let text = |value: &str| !value.is_empty() && value.len() <= MAX_TEXT_BYTES;
        if !text(&self.title) {
            return Err(ManifestError::Text("title"));
        }
        if !text(&self.version) {
            return Err(ManifestError::Text("version"));
        }
        let mut parts = Path::new(&self.run).components().peekable();
        if parts.peek().is_none() || !parts.all(|part| matches!(part, Component::Normal(_))) {
            return Err(ManifestError::Run);
        }
        if self.settings.len() > MAX_SETTINGS {
            return Err(ManifestError::Settings);
        }
        for (index, setting) in self.settings.iter().enumerate() {
            if !text(&setting.key) {
                return Err(ManifestError::Text("setting key"));
            }
            if setting.title.len() > MAX_TEXT_BYTES {
                return Err(ManifestError::Text("setting title"));
            }
            if self.settings[..index]
                .iter()
                .any(|other| other.key == setting.key)
            {
                return Err(ManifestError::Settings);
            }
        }
        Ok(())
    }
}
