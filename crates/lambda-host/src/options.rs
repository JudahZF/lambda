//! Shared checks of host settings: the command-line options and the
//! settings changes of `HostRequest::Change` use the same code.

use lambda_engine::cost::BudgetPercent;
use lambda_engine::plan::BlockFrames;
use lambda_protocol::HostChange;

/// The error when more than two Tunnel interfaces are given.
pub const TUNNEL_PATHS: &str = "Tunnel has at most two interfaces (A and B)";

/// Parses the network interface `IPv4[/PREFIX]` of `flag`. The default
/// prefix is 24.
///
/// # Errors
/// The address or prefix is invalid.
pub fn interface(flag: &str, text: &str) -> Result<tunnel_types::Interface, String> {
    let (ip, prefix) = text.split_once('/').unwrap_or((text, "24"));
    let address = ip
        .parse()
        .map_err(|_| format!("{flag} needs an IPv4 address"))?;
    let prefix = prefix
        .parse::<u8>()
        .ok()
        .filter(|prefix| *prefix <= 32)
        .ok_or("the interface prefix must be 0 to 32")?;
    Ok(tunnel_types::Interface { address, prefix })
}

/// Parses an admission budget in percent.
///
/// # Errors
/// The budget is outside 1 to 100.
pub fn budget(text: &str) -> Result<u8, String> {
    text.parse::<u8>()
        .ok()
        .and_then(BudgetPercent::new)
        .map(BudgetPercent::get)
        .ok_or_else(|| "--budget must be between 1 and 100".into())
}

/// Checks an engine name: 1 to 128 bytes, no control characters.
///
/// # Errors
/// The name is empty, too long or has a control character.
pub fn name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        Err("the engine name must be 1 to 128 bytes without control characters".into())
    } else {
        Ok(())
    }
}

/// Checks a MIDI input or output name: not empty, no control characters.
///
/// # Errors
/// The name is empty or has a control character.
pub fn midi_port(name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().any(char::is_control) {
        Err("a MIDI port name must be text without control characters".into())
    } else {
        Ok(())
    }
}

/// Adds the MIDI port `name` to `names` once, after [`midi_port`].
///
/// # Errors
/// The name is not valid.
pub fn add_midi_port(names: &mut Vec<String>, name: &str) -> Result<(), String> {
    midi_port(name)?;
    if !names.iter().any(|other| other == name) {
        names.push(name.to_owned());
    }
    Ok(())
}

/// The MIDI port names `names`, checked, without repeats.
///
/// # Errors
/// A name is not valid ([`midi_port`]).
fn midi_ports(names: &[String]) -> Result<Vec<String>, String> {
    let mut ports = Vec::new();
    for name in names {
        add_midi_port(&mut ports, name)?;
    }
    Ok(ports)
}

/// Checks a PTP priority1 for AES67 master mode: 0 to 254. 255 means
/// "never master", which is master mode off.
///
/// # Errors
/// The value is 255.
pub fn priority1(priority1: u8) -> Result<u8, String> {
    if priority1 < 255 {
        Ok(priority1)
    } else {
        Err("the AES67 priority1 must be 0 to 254; turn master off to only follow".into())
    }
}

/// Applies one settings change of `HostRequest::Change` to `settings`,
/// with the checks of the command line. A block size must be 1 to 1024.
///
/// # Errors
/// The value is not valid; `settings` may hold earlier changes of the
/// same request, so the caller drops them.
pub fn change(settings: &mut crate::Settings, change: &HostChange) -> Result<(), String> {
    match change {
        HostChange::Block(frames) => {
            settings.block =
                BlockFrames::new(*frames).ok_or("the block size must be 1 to 1024 frames")?;
        }
        HostChange::MidiInputs(names) => settings.midi_inputs = midi_ports(names)?,
        HostChange::MidiOutputs(names) => settings.midi_outputs = midi_ports(names)?,
        HostChange::TunnelInterfaces(texts) => {
            if texts.len() > 2 {
                return Err(TUNNEL_PATHS.into());
            }
            let paths = texts
                .iter()
                .map(|text| interface("the Tunnel interface", text))
                .collect::<Result<Vec<_>, _>>()?;
            settings.tunnel_interfaces = paths.first().map(|a| crate::tunnel::Interfaces {
                a: *a,
                b: paths.get(1).copied(),
            });
        }
        HostChange::Aes67Interface(text) => {
            settings.aes67_interface = text
                .as_deref()
                .map(|text| interface("the AES67 interface", text))
                .transpose()?;
        }
        HostChange::Aes67Master(master) => {
            settings.aes67_master = master.map(priority1).transpose()?;
        }
        HostChange::Workers(workers) => settings.workers = Some(*workers),
        HostChange::Budget(percent) => {
            settings.budget_percent =
                Some(BudgetPercent::new(*percent).ok_or("the budget must be between 1 and 100")?);
        }
        HostChange::Name(text) => {
            name(text)?;
            settings.name.clone_from(text);
        }
    }
    Ok(())
}

/// The AES67 host settings from the command line. Both applications
/// accept the same flags and save them in the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aes67Options {
    /// `--aes67-interface IPv4[/PREFIX]`.
    pub interface: Option<tunnel_types::Interface>,
    /// `--aes67-master on|off`.
    pub master: Option<bool>,
    /// `--aes67-priority1 N`.
    pub priority1: Option<u8>,
}

impl Aes67Options {
    /// The AES67 flags. Each takes a value.
    pub const FLAGS: [&str; 3] = ["--aes67-interface", "--aes67-master", "--aes67-priority1"];

    /// Takes one of [`Self::FLAGS`] and its value.
    ///
    /// # Errors
    /// The flag is given twice, is not an AES67 flag, or its value is
    /// invalid.
    pub fn parse(&mut self, flag: &str, value: &str) -> Result<(), String> {
        let twice = || format!("{flag} was given more than once");
        match flag {
            "--aes67-interface" => {
                let interface = interface(flag, value)?;
                self.interface
                    .replace(interface)
                    .map_or(Ok(()), |_| Err(twice()))
            }
            "--aes67-master" => {
                let master = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--aes67-master must be on or off".into()),
                };
                self.master.replace(master).map_or(Ok(()), |_| Err(twice()))
            }
            "--aes67-priority1" => {
                let priority1 = value
                    .parse::<u8>()
                    .ok()
                    .and_then(|value| priority1(value).ok())
                    .ok_or(
                        "--aes67-priority1 must be 0 to 254; use --aes67-master off to only follow",
                    )?;
                self.priority1
                    .replace(priority1)
                    .map_or(Ok(()), |_| Err(twice()))
            }
            _ => Err(format!("{flag} is not an AES67 option")),
        }
    }

    /// True if no AES67 flag was given.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Writes the given values into `settings`. `--aes67-priority1` alone
    /// turns master mode on.
    ///
    /// # Errors
    /// `--aes67-master off` with `--aes67-priority1`.
    pub fn apply(&self, settings: &mut crate::Settings) -> Result<(), String> {
        if let Some(interface) = self.interface {
            settings.aes67_interface = Some(interface);
        }
        settings.aes67_master = match (self.master, self.priority1) {
            (Some(false), Some(_)) => {
                return Err("--aes67-priority1 needs --aes67-master on".into());
            }
            (Some(false), None) => None,
            (_, Some(priority1)) => Some(priority1),
            (Some(true), None) => Some(
                settings
                    .aes67_master
                    .unwrap_or(crate::paths::DEFAULT_AES67_PRIORITY1),
            ),
            (None, None) => settings.aes67_master,
        };
        Ok(())
    }
}

/// The redundancy role from the command line: `--role`, `--group` and
/// `--peer`. `lambda-engine serve` saves it in the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoleOptions {
    /// `--role standalone|main|backup`: main and backup name the engine's
    /// side of the protected group.
    pub role: Option<String>,
    /// `--group N`: the Tunnel protected group, 1 to 65535.
    pub group: Option<std::num::NonZeroU16>,
    /// `--peer HOST[:PORT]`: the control address of the other engine.
    pub peer: Option<String>,
}

impl RoleOptions {
    /// The role flags. Each takes a value.
    pub const FLAGS: [&str; 3] = ["--role", "--group", "--peer"];

    /// Takes one of [`Self::FLAGS`] and its value.
    ///
    /// # Errors
    /// The flag is given twice, is not a role flag, or its value is
    /// invalid.
    pub fn parse(&mut self, flag: &str, value: &str) -> Result<(), String> {
        let twice = || format!("{flag} was given more than once");
        match flag {
            "--role" => {
                if !matches!(value, "standalone" | "main" | "backup") {
                    return Err("--role must be standalone, main or backup".into());
                }
                self.role
                    .replace(value.to_owned())
                    .map_or(Ok(()), |_| Err(twice()))
            }
            "--group" => {
                let group = value
                    .parse()
                    .map_err(|_| "--group must be between 1 and 65535")?;
                self.group.replace(group).map_or(Ok(()), |_| Err(twice()))
            }
            "--peer" => {
                if value.is_empty() || value.len() > 255 || value.chars().any(char::is_whitespace) {
                    return Err("--peer must be HOST[:PORT]".into());
                }
                self.peer
                    .replace(value.to_owned())
                    .map_or(Ok(()), |_| Err(twice()))
            }
            _ => Err(format!("{flag} is not a role option")),
        }
    }

    /// The role that the flags give, or `None` if no flag was given.
    ///
    /// # Errors
    /// `--group` or `--peer` without `--role`, a main or backup without
    /// `--group` and `--peer`, or a standalone engine with either.
    pub fn role(&self) -> Result<Option<crate::redundancy::Role>, String> {
        use crate::redundancy::Role;
        use crate::tunnel::protect::Side;
        let Some(role) = self.role.as_deref() else {
            return if *self == Self::default() {
                Ok(None)
            } else {
                Err("--group and --peer need --role".into())
            };
        };
        let side = match role {
            "standalone" if self.group.is_none() && self.peer.is_none() => {
                return Ok(Some(Role::Standalone));
            }
            "standalone" => return Err("--role standalone takes no --group or --peer".into()),
            "main" => Side::Main,
            _ => Side::Backup,
        };
        let group = self.group.ok_or(format!("--role {role} needs --group"))?;
        let peer = self
            .peer
            .clone()
            .ok_or(format!("--role {role} needs --peer HOST[:PORT]"))?;
        Ok(Some(Role::Protected {
            group,
            side,
            peer: Some(peer),
        }))
    }
}
