//! The data directory, its subdirectories and the host settings file.
//!
//! | Path | Contents |
//! | --- | --- |
//! | `shows/` | The show store: the library, the running show and the user presets |
//! | `calibration/` | Stored cost tables, one per rate, block and pool size |
//! | `tls/` | The engine certificate and key |
//! | `clients/` | Paired client tokens, hashed |
//! | `remote-clients/` | Desktop remote addresses, bearer tokens and TLS pins |
//! | `peer-client/` | The token and TLS pin for the other engine of a protected group |
//! | `control-side` | The side of the protected group in control: `main` or `backup` |
//! | `tunnel/` | Tunnel device state and endpoint IDs |
//! | `settings` | Host settings, CBOR |
//! | `preamps` | The preamp targets that this engine owns, CBOR |
//! | `drivers` | The preamp drivers that are on, with their package hashes and setting values, CBOR |
//! | `surface` | The Mackie Control surface: its units and what Rec does, CBOR |
//! | `preamp-drivers/` | The preamp driver packages, one folder each |
//! | `preamp-driver-state/` | Each preamp driver's own files, one folder each |
//! | `preamp-driver-run/` | Each preamp driver's run copy of its package, made and hashed at each start |

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use lambda_engine::plan::BlockFrames;
use lambda_model::cbor::{self, CborError};
use lambda_protocol::EngineId;
use uuid::Uuid;

use crate::audio::StoredDevice;
use crate::redundancy::Role;
use crate::tunnel::protect::Side;

/// The environment variable that overrides the default data directory.
pub const DATA_DIR_VAR: &str = "LAMBDA_DATA_DIR";

/// Where the data directory is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DataDir {
    /// [`DATA_DIR_VAR`] if set, else the platform data directory for
    /// `uk.co` / `Quanta Systems` / `Lambda`.
    #[default]
    Default,
    /// This directory.
    At(PathBuf),
}

impl DataDir {
    /// The data directory path. Creates nothing.
    ///
    /// # Errors
    ///
    /// [`DataDir::Default`] without [`DATA_DIR_VAR`] on a platform with no
    /// home directory.
    pub fn resolve(&self) -> Result<PathBuf, PathsError> {
        match self {
            Self::At(path) => Ok(path.clone()),
            Self::Default => match std::env::var_os(DATA_DIR_VAR) {
                Some(path) => Ok(PathBuf::from(path)),
                None => Ok(
                    directories::ProjectDirs::from("uk.co", "Quanta Systems", "Lambda")
                        .ok_or(PathsError::NoHome)?
                        .data_dir()
                        .to_owned(),
                ),
            },
        }
    }
}

/// A data directory operation failed.
#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    /// The platform has no home directory for the default data directory.
    #[error("no home directory for the Lambda data directory")]
    NoHome,
    /// A file operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The error.
        source: io::Error,
    },
    /// The settings file is not a settings document of this version.
    #[error("the settings file is not readable: {0}")]
    Settings(CborError),
}

/// The paths of one data directory. [`Paths::open`] creates every
/// directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    root: PathBuf,
    shows: PathBuf,
    calibration: PathBuf,
    tls: PathBuf,
    clients: PathBuf,
    remote_clients: PathBuf,
    peer_client: PathBuf,
    tunnel: PathBuf,
    plugins: PathBuf,
    settings: PathBuf,
}

impl Paths {
    /// Resolves `dir` and creates the data directory and its
    /// subdirectories if needed.
    ///
    /// # Errors
    ///
    /// No home directory, or a directory could not be created.
    pub fn open(dir: &DataDir) -> Result<Self, PathsError> {
        let root = dir.resolve()?;
        let paths = Self {
            shows: root.join("shows"),
            calibration: root.join("calibration"),
            tls: root.join("tls"),
            clients: root.join("clients"),
            remote_clients: root.join("remote-clients"),
            peer_client: root.join("peer-client"),
            tunnel: root.join("tunnel"),
            plugins: root.join("plugins"),
            settings: root.join("settings"),
            root,
        };
        // Before settings version 6, only a backup had credentials, for
        // its main.
        let legacy = paths.root.join("main-client");
        if legacy.is_dir() && !paths.peer_client.exists() {
            fs::rename(&legacy, &paths.peer_client).map_err(|source| PathsError::Io {
                path: legacy.clone(),
                source,
            })?;
        }
        for dir in [
            &paths.shows,
            &paths.calibration,
            &paths.tls,
            &paths.clients,
            &paths.remote_clients,
            &paths.peer_client,
            &paths.tunnel,
            &paths.plugins,
        ] {
            fs::create_dir_all(dir).map_err(|source| PathsError::Io {
                path: dir.clone(),
                source,
            })?;
        }
        Ok(paths)
    }

    /// The data directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The show store directory.
    pub fn shows(&self) -> &Path {
        &self.shows
    }

    /// The calibration directory.
    pub fn calibration(&self) -> &Path {
        &self.calibration
    }

    /// The calibration file for a rate, block size and worker pool.
    pub fn calibration_table(
        &self,
        rate: lambda_model::SampleRate,
        block: lambda_engine::plan::BlockFrames,
        workers: u16,
    ) -> PathBuf {
        self.calibration
            .join(format!("{}-{}-{workers}.cbor", rate.hz(), block.get()))
    }

    /// Desktop remote credentials and saved addresses.
    pub fn remote_clients(&self) -> &Path {
        &self.remote_clients
    }

    /// The credential store for the other engine of a protected group:
    /// the token and the certificate pin.
    pub fn peer_client(&self) -> &Path {
        &self.peer_client
    }

    /// The record of the side of the protected group in control. The host
    /// writes it at each change of control.
    pub fn control_side(&self) -> PathBuf {
        self.root.join("control-side")
    }

    /// The TLS directory: certificate and key.
    pub fn tls(&self) -> &Path {
        &self.tls
    }

    /// The paired clients directory.
    pub fn clients(&self) -> &Path {
        &self.clients
    }

    /// The Tunnel state directory.
    pub fn tunnel(&self) -> &Path {
        &self.tunnel
    }

    /// The plug-in directory: the plug-in settings, the scan catalogue, the
    /// quarantine and the Wine prefix (Linux).
    pub fn plugins(&self) -> &Path {
        &self.plugins
    }

    /// The settings file.
    pub fn settings(&self) -> &Path {
        &self.settings
    }
}

/// The version of the settings document.
const SETTINGS_VERSION: u16 = 9;

/// Version 1 settings, before explicit Tunnel interfaces.
type LegacySettingsDocument = (u16, EngineId, String, u16, Vec<String>);
type InterfaceDocument = (u32, u8);
type Version2SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
);

type Version3SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
    Option<std::num::NonZeroU16>,
    Option<u8>,
);

/// Version 4 adds the AES67 interface and the AES67 master priority1.
type Version4SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
    Option<std::num::NonZeroU16>,
    Option<u8>,
    Option<InterfaceDocument>,
    Option<u8>,
);

/// The redundancy role: none for standalone, else `[side, group, peer
/// address]`, with side 0 for main and 1 for backup. Version 5 has the
/// same shape: a main has no peer address, a backup has its main's.
type RoleDocument = (u8, u16, Option<String>);

/// Version 5 adds the redundancy role; version 6 gives a main its peer
/// address. The two have one shape.
type Version6SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
    Option<std::num::NonZeroU16>,
    Option<u8>,
    Option<InterfaceDocument>,
    Option<u8>,
    Option<RoleDocument>,
);

/// Version 7 adds the block size that the host asks a local device for.
type Version7SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
    Option<std::num::NonZeroU16>,
    Option<u8>,
    Option<InterfaceDocument>,
    Option<u8>,
    Option<RoleDocument>,
    u16,
);

/// Version 8 adds the MIDI outputs for feedback.
type Version8SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
    Option<std::num::NonZeroU16>,
    Option<u8>,
    Option<InterfaceDocument>,
    Option<u8>,
    Option<RoleDocument>,
    u16,
    Vec<String>,
);

/// An extra device: `[uid, name, inputs, outputs]`.
type DeviceDocument = (String, String, u16, u16);

/// Version 9 adds the extra local devices.
type SettingsDocument = (
    u16,
    EngineId,
    String,
    u16,
    Vec<String>,
    Option<(InterfaceDocument, Option<InterfaceDocument>)>,
    Option<std::num::NonZeroU16>,
    Option<u8>,
    Option<InterfaceDocument>,
    Option<u8>,
    Option<RoleDocument>,
    u16,
    Vec<String>,
    Vec<DeviceDocument>,
);

/// The host settings. The settings file keeps them between runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The stable engine ID, made at first start.
    pub engine: EngineId,
    /// The engine name that clients see.
    pub name: String,
    /// The WebSocket server port.
    pub port: u16,
    /// The MIDI input ports to open, by port name.
    pub midi_inputs: Vec<String>,
    /// The MIDI output ports to send feedback to, by port name.
    pub midi_outputs: Vec<String>,
    /// Explicit IPv4 interfaces for Tunnel paths A and B. None disables Tunnel.
    pub tunnel_interfaces: Option<tunnel_host::net::Interfaces>,
    /// Pool size, including the lead. None selects the machine default.
    pub workers: Option<std::num::NonZeroU16>,
    /// Admission budget. None selects 70 percent.
    pub budget_percent: Option<lambda_engine::cost::BudgetPercent>,
    /// The IPv4 interface of AES67. None: an AES67 show waits for one.
    pub aes67_interface: Option<tunnel_types::Interface>,
    /// The PTP priority1 with which the host may be the AES67 grandmaster,
    /// or None: it only follows. The default is
    /// [`DEFAULT_AES67_PRIORITY1`].
    pub aes67_master: Option<u8>,
    /// The redundancy role. The default is standalone.
    pub role: Role,
    /// The block size that the host asks a local device for. A JACK server
    /// keeps its own. The default is [`crate::audio::DEFAULT_FRAMES`].
    pub block: BlockFrames,
    /// The extra local devices that a Core Audio clock device runs with, in
    /// channel order, with their counts when the operator added them.
    pub devices: Vec<StoredDevice>,
    /// The preamp targets that this engine owns, each once. The `preamps`
    /// file keeps them, beside the settings file.
    pub preamp_owner: Vec<lambda_model::PreampTarget>,
    /// The preamp drivers that are on or have setting values, by name.
    /// The `drivers` file keeps them, beside the settings file.
    pub drivers: Vec<lambda_protocol::DriverSettings>,
    /// The Mackie Control surface, if any: its units and Rec. The
    /// `surface` file keeps it, beside the settings file.
    pub surface: Option<lambda_protocol::SurfaceSettings>,
}

/// The version of the `preamps` file: `[1, [* preamp-target]]`.
const PREAMPS_VERSION: u16 = 1;

/// Reads the `preamps` file: none when it does not exist.
fn load_preamp_owner(paths: &Paths) -> Result<Vec<lambda_model::PreampTarget>, PathsError> {
    let path = paths.root().join("preamps");
    match fs::read(&path) {
        Ok(bytes) => match cbor::decode::<(u16, Vec<lambda_model::PreampTarget>)>(&bytes) {
            Ok((PREAMPS_VERSION, targets)) => Ok(targets),
            Ok(_) => Err(PathsError::Settings(CborError::UnknownValue)),
            Err(error) => Err(PathsError::Settings(error)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(PathsError::Io { path, source }),
    }
}

/// The version of the `drivers` file: `[1, [* driver-setting]]`.
const DRIVERS_VERSION: u16 = 1;

/// Reads the `drivers` file: none when it does not exist.
fn load_drivers(paths: &Paths) -> Result<Vec<lambda_protocol::DriverSettings>, PathsError> {
    let path = paths.root().join("drivers");
    match fs::read(&path) {
        Ok(bytes) => match cbor::decode::<(u16, Vec<lambda_protocol::DriverSettings>)>(&bytes) {
            Ok((DRIVERS_VERSION, drivers)) => Ok(drivers),
            Ok(_) => Err(PathsError::Settings(CborError::UnknownValue)),
            Err(error) => Err(PathsError::Settings(error)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(PathsError::Io { path, source }),
    }
}

/// The version of the `surface` file: `[2, ? surface-settings]`. Version
/// 1 held one port pair, `[1, ? surface-unit]`: a main unit, Rec off.
const SURFACE_VERSION: u16 = 2;

/// Reads the `surface` file: none when it does not exist.
fn load_surface(paths: &Paths) -> Result<Option<lambda_protocol::SurfaceSettings>, PathsError> {
    use lambda_protocol::{SurfaceSettings, SurfaceUnit};
    let path = paths.root().join("surface");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(PathsError::Io { path, source }),
    };
    match cbor::decode::<(u16, Option<SurfaceSettings>)>(&bytes) {
        Ok((SURFACE_VERSION, surface)) => Ok(surface),
        Ok(_) => Err(PathsError::Settings(CborError::UnknownValue)),
        Err(error) => match cbor::decode::<(u16, Option<SurfaceUnit>)>(&bytes) {
            Ok((1, unit)) => Ok(unit.map(|unit| SurfaceSettings {
                units: vec![unit],
                rec: lambda_protocol::RecButton::Off,
            })),
            _ => Err(PathsError::Settings(error)),
        },
    }
}

/// The default AES67 master priority1: below the default of real
/// grandmasters (128), so that any of them wins.
pub const DEFAULT_AES67_PRIORITY1: u8 = 250;

const DEFAULT_AES67_MASTER: Option<u8> = Some(DEFAULT_AES67_PRIORITY1);

impl Settings {
    /// The default WebSocket server port.
    pub const DEFAULT_PORT: u16 = crate::server::DEFAULT_PORT;

    /// Reads the settings file. If there is none, makes new settings with a
    /// new engine ID and writes them.
    ///
    /// # Errors
    ///
    /// The file cannot be read, decoded or written.
    #[allow(clippy::too_many_lines, reason = "one field per setting")]
    pub fn load(paths: &Paths) -> Result<Self, PathsError> {
        let path = paths.settings();
        match fs::read(path) {
            Ok(bytes) => {
                let document = migrate(&bytes).map_err(PathsError::Settings)?;
                let (
                    version,
                    engine,
                    name,
                    port,
                    midi_inputs,
                    interfaces,
                    workers,
                    budget,
                    aes67_interface,
                    aes67_master,
                    role,
                    block,
                    midi_outputs,
                    devices,
                ) = document;
                let block =
                    BlockFrames::new(block).ok_or(PathsError::Settings(CborError::Malformed))?;
                let budget_percent = budget
                    .map(|value| {
                        lambda_engine::cost::BudgetPercent::new(value)
                            .ok_or(PathsError::Settings(CborError::Malformed))
                    })
                    .transpose()?;
                let interface = |(address, prefix)| {
                    if prefix <= 32 {
                        Ok(tunnel_types::Interface {
                            address: std::net::Ipv4Addr::from(address),
                            prefix,
                        })
                    } else {
                        Err(PathsError::Settings(CborError::Malformed))
                    }
                };
                let tunnel_interfaces = interfaces
                    .map(|(a, b)| {
                        Ok::<_, PathsError>(tunnel_host::net::Interfaces {
                            a: interface(a)?,
                            b: b.map(interface).transpose()?,
                        })
                    })
                    .transpose()?;
                let aes67_interface = aes67_interface.map(interface).transpose()?;
                let role = role.map_or(Ok(Role::Standalone), decode_role)?;
                if version != SETTINGS_VERSION {
                    return Err(PathsError::Settings(CborError::UnknownValue));
                }
                Ok(Self {
                    preamp_owner: load_preamp_owner(paths)?,
                    drivers: load_drivers(paths)?,
                    surface: load_surface(paths)?,
                    engine,
                    name,
                    port,
                    midi_inputs,
                    midi_outputs,
                    tunnel_interfaces,
                    workers,
                    budget_percent,
                    aes67_interface,
                    aes67_master,
                    role,
                    block,
                    devices: devices
                        .into_iter()
                        .map(|(uid, name, inputs, outputs)| StoredDevice {
                            uid,
                            name,
                            inputs,
                            outputs,
                        })
                        .collect(),
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let settings = Self {
                    engine: EngineId(Uuid::now_v7()),
                    name: "Lambda".into(),
                    port: Self::DEFAULT_PORT,
                    midi_inputs: Vec::new(),
                    midi_outputs: Vec::new(),
                    tunnel_interfaces: None,
                    workers: None,
                    budget_percent: None,
                    aes67_interface: None,
                    aes67_master: DEFAULT_AES67_MASTER,
                    role: Role::Standalone,
                    block: default_block(),
                    devices: Vec::new(),
                    preamp_owner: load_preamp_owner(paths)?,
                    drivers: load_drivers(paths)?,
                    surface: load_surface(paths)?,
                };
                settings.save(paths)?;
                Ok(settings)
            }
            Err(source) => Err(PathsError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// Writes the settings file atomically.
    ///
    /// # Errors
    ///
    /// The file cannot be written.
    pub fn save(&self, paths: &Paths) -> Result<(), PathsError> {
        let encode =
            |interface: tunnel_types::Interface| (u32::from(interface.address), interface.prefix);
        let document: SettingsDocument = (
            SETTINGS_VERSION,
            self.engine,
            self.name.clone(),
            self.port,
            self.midi_inputs.clone(),
            self.tunnel_interfaces
                .map(|interfaces| (encode(interfaces.a), interfaces.b.map(encode))),
            self.workers,
            self.budget_percent
                .map(lambda_engine::cost::BudgetPercent::get),
            self.aes67_interface.map(encode),
            self.aes67_master,
            match &self.role {
                Role::Standalone => None,
                Role::Protected { group, side, peer } => Some((
                    match side {
                        Side::Main => 0,
                        Side::Backup => 1,
                    },
                    group.get(),
                    peer.clone(),
                )),
            },
            self.block.get(),
            self.midi_outputs.clone(),
            self.devices
                .iter()
                .map(|device| {
                    (
                        device.uid.clone(),
                        device.name.clone(),
                        device.inputs,
                        device.outputs,
                    )
                })
                .collect(),
        );
        write_atomic(paths.settings(), &cbor::encode(&document))?;
        let owner = (PREAMPS_VERSION, &self.preamp_owner);
        write_atomic(&paths.root().join("preamps"), &cbor::encode(&owner))?;
        let drivers = (DRIVERS_VERSION, &self.drivers);
        write_atomic(&paths.root().join("drivers"), &cbor::encode(&drivers))?;
        let surface = (SURFACE_VERSION, &self.surface);
        write_atomic(&paths.root().join("surface"), &cbor::encode(&surface))
    }
}

/// The default block size of the settings.
const fn default_block() -> BlockFrames {
    match BlockFrames::new(crate::audio::DEFAULT_FRAMES) {
        Some(block) => block,
        None => panic!("the default block size is valid"),
    }
}

/// Decodes a settings document of any version as the current version.
/// Versions 1 to 8 get the defaults of the fields that they lack.
fn migrate(bytes: &[u8]) -> Result<SettingsDocument, CborError> {
    let block = crate::audio::DEFAULT_FRAMES;
    cbor::decode::<SettingsDocument>(bytes)
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, role, block, midi_outputs): Version8SettingsDocument = cbor::decode(bytes)?;
        if version != 8 { return Err(CborError::UnknownValue); }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, role, block, midi_outputs, Vec::new()))
    })
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, role, block): Version7SettingsDocument = cbor::decode(bytes)?;
        if version != 7 { return Err(CborError::UnknownValue); }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, role, block, Vec::new(), Vec::new()))
    })
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, role): Version6SettingsDocument = cbor::decode(bytes)?;
        if !matches!(version, 5 | 6) { return Err(CborError::UnknownValue); }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, role, block, Vec::new(), Vec::new()))
    })
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master): Version4SettingsDocument = cbor::decode(bytes)?;
        if version != 4 { return Err(CborError::UnknownValue); }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, interfaces, workers, budget, aes67_interface, aes67_master, None, block, Vec::new(), Vec::new()))
    })
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs, interfaces, workers, budget): Version3SettingsDocument = cbor::decode(bytes)?;
        if version != 3 { return Err(CborError::UnknownValue); }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, interfaces, workers, budget, None, DEFAULT_AES67_MASTER, None, block, Vec::new(), Vec::new()))
    })
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs, interfaces): Version2SettingsDocument = cbor::decode(bytes)?;
        if version != 2 { return Err(CborError::UnknownValue); }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, interfaces, None, None, None, DEFAULT_AES67_MASTER, None, block, Vec::new(), Vec::new()))
    })
    .or_else(|_| {
        let (version, engine, name, port, midi_inputs): LegacySettingsDocument =
            cbor::decode(bytes)?;
        if version != 1 {
            return Err(CborError::UnknownValue);
        }
        Ok((SETTINGS_VERSION, engine, name, port, midi_inputs, None, None, None, None, DEFAULT_AES67_MASTER, None, block, Vec::new(), Vec::new()))
    })
}

/// The role of a role document.
fn decode_role((side, group, peer): RoleDocument) -> Result<Role, PathsError> {
    let malformed = || PathsError::Settings(CborError::Malformed);
    let group = std::num::NonZeroU16::new(group).ok_or_else(malformed)?;
    let side = match side {
        0 => Side::Main,
        1 => Side::Backup,
        _ => return Err(malformed()),
    };
    Ok(Role::Protected { group, side, peer })
}

/// Writes `bytes` to `path` atomically: a temporary file in the same
/// directory, fsync, rename, then fsync of the directory.
///
/// # Errors
///
/// A file operation failed. The old file stays intact if the rename did
/// not happen.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), PathsError> {
    let io_error = |source| PathsError::Io {
        path: path.to_owned(),
        source,
    };
    let directory = path.parent().unwrap_or(Path::new("."));
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    let mut file = File::create(&temporary).map_err(io_error)?;
    file.write_all(bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)?;
    drop(file);
    fs::rename(&temporary, path).map_err(io_error)?;
    File::open(directory)
        .and_then(|directory| directory.sync_all())
        .map_err(io_error)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    /// The engine ID identifies an engine to paired clients and in mDNS, so
    /// it must survive restarts.
    #[test]
    fn settings_keep_the_engine_id_across_loads() {
        let root = std::env::temp_dir().join(format!("lambda-paths-{}", Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        let first = Settings::load(&paths).unwrap();
        assert_eq!(first.port, Settings::DEFAULT_PORT);
        let mut changed = first.clone();
        changed.midi_inputs.push("Faders".into());
        changed.workers = std::num::NonZeroU16::new(3);
        changed.budget_percent = lambda_engine::cost::BudgetPercent::new(60);
        changed.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), changed);
        fs::remove_dir_all(root).unwrap();
    }
    /// A backup paired before version 6 keeps its pairing with the main.
    #[test]
    fn main_credentials_become_peer_credentials() {
        let root = std::env::temp_dir().join(format!("lambda-paths-{}", Uuid::now_v7()));
        fs::create_dir_all(root.join("main-client")).unwrap();
        fs::write(root.join("main-client/token"), b"token").unwrap();
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        assert_eq!(
            fs::read(paths.peer_client().join("token")).unwrap(),
            b"token"
        );
        assert!(!root.join("main-client").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one document per settings version")]
    fn old_settings_migrate_and_network_settings_round_trip() {
        let root = std::env::temp_dir().join(format!("lambda-settings-{}", Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        let old: LegacySettingsDocument = (
            1,
            EngineId(Uuid::now_v7()),
            "Rack".into(),
            5191,
            vec!["Faders".into()],
        );
        write_atomic(paths.settings(), &cbor::encode(&old)).unwrap();
        let mut settings = Settings::load(&paths).unwrap();
        assert_eq!(settings.engine, old.1);
        assert_eq!(settings.tunnel_interfaces, None);
        settings.tunnel_interfaces = Some(tunnel_host::net::Interfaces {
            a: tunnel_types::Interface {
                address: "10.0.0.2".parse().unwrap(),
                prefix: 24,
            },
            b: Some(tunnel_types::Interface {
                address: "10.1.0.2".parse().unwrap(),
                prefix: 24,
            }),
        });
        let version2: Version2SettingsDocument = (
            2,
            settings.engine,
            settings.name.clone(),
            settings.port,
            settings.midi_inputs.clone(),
            settings.tunnel_interfaces.map(|interfaces| {
                (
                    (u32::from(interfaces.a.address), interfaces.a.prefix),
                    interfaces.b.map(|b| (u32::from(b.address), b.prefix)),
                )
            }),
        );
        write_atomic(paths.settings(), &cbor::encode(&version2)).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        settings.workers = std::num::NonZeroU16::new(3);
        settings.budget_percent = lambda_engine::cost::BudgetPercent::new(60);
        let version3: Version3SettingsDocument = (
            3,
            version2.1,
            version2.2,
            version2.3,
            version2.4,
            version2.5,
            settings.workers,
            Some(60),
        );
        write_atomic(paths.settings(), &cbor::encode(&version3)).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        assert_eq!(settings.aes67_master, Some(DEFAULT_AES67_PRIORITY1));
        settings.aes67_interface = Some(tunnel_types::Interface {
            address: "192.168.10.2".parse().unwrap(),
            prefix: 24,
        });
        settings.aes67_master = None;
        let version4: Version4SettingsDocument = (
            4,
            settings.engine,
            settings.name.clone(),
            settings.port,
            settings.midi_inputs.clone(),
            version2.5,
            settings.workers,
            Some(60),
            Some((u32::from(Ipv4Addr::new(192, 168, 10, 2)), 24)),
            None,
        );
        write_atomic(paths.settings(), &cbor::encode(&version4)).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        assert_eq!(settings.role, Role::Standalone);
        let group = std::num::NonZeroU16::new(7).unwrap();
        // Version 5: a main without its backup's address, a backup with
        // its main's.
        for (role, migrated) in [
            (
                (0, 7, None),
                Role::Protected {
                    group,
                    side: Side::Main,
                    peer: None,
                },
            ),
            (
                (1, 7, Some("10.0.0.10:5190".to_owned())),
                Role::Protected {
                    group,
                    side: Side::Backup,
                    peer: Some("10.0.0.10:5190".into()),
                },
            ),
        ] {
            let version5: Version6SettingsDocument = (
                5,
                settings.engine,
                settings.name.clone(),
                settings.port,
                settings.midi_inputs.clone(),
                version2.5,
                settings.workers,
                Some(60),
                Some((u32::from(Ipv4Addr::new(192, 168, 10, 2)), 24)),
                None,
                Some(role),
            );
            write_atomic(paths.settings(), &cbor::encode(&version5)).unwrap();
            settings.role = migrated;
            assert_eq!(Settings::load(&paths).unwrap(), settings);
        }
        settings.role = Role::Protected {
            group,
            side: Side::Main,
            peer: Some("10.0.0.11:5190".into()),
        };
        // Version 6 gets the default block size; version 7 keeps its own.
        let version6: Version6SettingsDocument = (
            6,
            settings.engine,
            settings.name.clone(),
            settings.port,
            settings.midi_inputs.clone(),
            version2.5,
            settings.workers,
            Some(60),
            Some((u32::from(Ipv4Addr::new(192, 168, 10, 2)), 24)),
            None,
            Some((0, 7, Some("10.0.0.11:5190".to_owned()))),
        );
        write_atomic(paths.settings(), &cbor::encode(&version6)).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        assert_eq!(settings.block.get(), crate::audio::DEFAULT_FRAMES);
        settings.block = BlockFrames::new(256).unwrap();
        settings.midi_inputs = vec!["X-Touch".into()];
        // Version 7 has no MIDI outputs; version 8 keeps its own.
        let version7: Version7SettingsDocument = (
            7,
            settings.engine,
            settings.name.clone(),
            settings.port,
            settings.midi_inputs.clone(),
            version2.5,
            settings.workers,
            Some(60),
            Some((u32::from(Ipv4Addr::new(192, 168, 10, 2)), 24)),
            None,
            Some((0, 7, Some("10.0.0.11:5190".to_owned()))),
            256,
        );
        write_atomic(paths.settings(), &cbor::encode(&version7)).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        assert!(settings.midi_outputs.is_empty());
        settings.midi_outputs = vec!["X-Touch".into(), "Lamps".into()];
        // Version 8 has no extra devices; version 9 keeps them in order.
        let version8: Version8SettingsDocument = (
            8,
            settings.engine,
            settings.name.clone(),
            settings.port,
            settings.midi_inputs.clone(),
            version2.5,
            settings.workers,
            Some(60),
            Some((u32::from(Ipv4Addr::new(192, 168, 10, 2)), 24)),
            None,
            Some((0, 7, Some("10.0.0.11:5190".to_owned()))),
            256,
            settings.midi_outputs.clone(),
        );
        write_atomic(paths.settings(), &cbor::encode(&version8)).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        assert!(settings.devices.is_empty());
        settings.devices = vec![
            StoredDevice {
                uid: "BuiltInMicrophoneDevice".into(),
                name: "MacBook Pro Microphone".into(),
                inputs: 1,
                outputs: 0,
            },
            StoredDevice {
                uid: "LoopbackAudio".into(),
                name: "Loopback Audio".into(),
                inputs: 2,
                outputs: 2,
            },
        ];
        settings.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
        assert!(paths.remote_clients().is_dir());
        assert!(paths.peer_client().is_dir());
        fs::remove_dir_all(root).unwrap();
    }
}
