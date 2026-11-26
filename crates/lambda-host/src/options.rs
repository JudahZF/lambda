//! Shared checks of host settings: the command-line options and the
//! settings changes of `HostRequest::Change` use the same code.

use lambda_engine::cost::BudgetPercent;
use lambda_engine::plan::BlockFrames;
use lambda_model::ClockSource;
use lambda_protocol::HostChange;
use quanta_audio_io::{DeviceId, DeviceInfo, MAX_CHANNELS};

use crate::audio::{StoredDevice, capped};
use crate::plugin_settings::{MAX_WORKER_CAP, PluginSettings};

/// The refusal of a plug-in setting on a host that runs no plug-ins.
const NO_PLUGINS: &str = "this engine runs no plug-ins";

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

/// Parses the preamp count of the development option `--fake-preamps N`.
///
/// # Errors
/// The count is outside 1 to 64.
pub fn fake_preamps(text: &str) -> Result<u16, String> {
    text.parse::<u16>()
        .ok()
        .filter(|count| (1..=64).contains(count))
        .ok_or_else(|| "--fake-preamps must be between 1 and 64".into())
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

/// Checks the Mackie Control surface: one main unit, at most
/// [`lambda_protocol::MAX_EXTENDERS`] extenders, each port once, and no port
/// of the MIDI map (one fader move would then act twice).
///
/// # Errors
/// The surface breaks one of these rules.
fn check_surface(settings: &crate::Settings) -> Result<(), String> {
    let Some(surface) = &settings.surface else {
        return Ok(());
    };
    let units = &surface.units;
    let extenders = units.iter().filter(|unit| unit.extender).count();
    if units.len() - extenders != 1 {
        return Err("a Mackie Control surface needs exactly one main unit".into());
    }
    if extenders > lambda_protocol::MAX_EXTENDERS {
        return Err(format!(
            "a Mackie Control surface has at most {} extenders",
            lambda_protocol::MAX_EXTENDERS
        ));
    }
    for (index, unit) in units.iter().enumerate() {
        midi_port(&unit.input)?;
        midi_port(&unit.output)?;
        let earlier = &units[..index];
        if earlier
            .iter()
            .any(|other| other.input == unit.input || other.output == unit.output)
        {
            return Err("two units of the Mackie Control surface use the same port".into());
        }
        if settings.midi_inputs.contains(&unit.input)
            || settings.midi_outputs.contains(&unit.output)
        {
            return Err(
                "a port of the Mackie Control surface is a MIDI map port too; turn it off there first"
                    .into(),
            );
        }
    }
    Ok(())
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

/// The extra devices of `uids`, in order, for a show on `clock`, with the
/// devices of the last listing. A stored UID keeps its stored entry, also
/// while its device is gone or is the clock. A new UID takes the name and
/// the channel counts that its device has now.
///
/// # Errors
/// A UID is in the list twice; a new UID is the clock device, is not
/// listed or is not a Core Audio device; the clock device is a JACK server;
/// or with a new UID, the clock device and the extra devices have more
/// than [`MAX_CHANNELS`] channels in a direction.
pub fn extra_devices(
    stored: &[StoredDevice],
    uids: &[String],
    clock: &ClockSource,
    devices: &[DeviceInfo],
) -> Result<Vec<StoredDevice>, String> {
    let clock = match clock {
        ClockSource::Local(uid) => Some(uid),
        ClockSource::Tunnel | ClockSource::Aes67 { .. } => None,
    };
    let clock_device = clock.and_then(|uid| devices.iter().find(|device| device.uid == *uid));
    if !uids.is_empty() && clock_device.is_some_and(|device| device.id == DeviceId::Jack) {
        return Err("a JACK server is one device: extra devices need a Core Audio clock".into());
    }
    let mut list: Vec<StoredDevice> = Vec::new();
    let mut added = false;
    for uid in uids {
        if list.iter().any(|device| device.uid == *uid) {
            return Err(format!("the device {uid:?} is in the list twice"));
        }
        if let Some(device) = stored.iter().find(|device| device.uid == *uid) {
            list.push(device.clone());
            continue;
        }
        if clock == Some(uid) {
            return Err(format!("{uid:?} is the clock device"));
        }
        let device = devices
            .iter()
            .find(|device| device.uid == *uid)
            .ok_or_else(|| format!("no audio device is named {uid:?}"))?;
        if !matches!(device.id, DeviceId::CoreAudio(_)) {
            return Err(format!("{uid:?} is not a Core Audio device"));
        }
        added = true;
        list.push(StoredDevice {
            uid: uid.clone(),
            name: device.name.clone(),
            inputs: capped(device.input_channels),
            outputs: capped(device.output_channels),
        });
    }
    if added {
        let total = |own: u32, count: fn(&StoredDevice) -> u16| {
            let extras = list
                .iter()
                .filter(|device| Some(&device.uid) != clock)
                .map(|device| u32::from(count(device)));
            u32::from(capped(own)) + extras.sum::<u32>()
        };
        let inputs = total(
            clock_device.map_or(0, |device| device.input_channels),
            |device| device.inputs,
        );
        let outputs = total(
            clock_device.map_or(0, |device| device.output_channels),
            |device| device.outputs,
        );
        if inputs.max(outputs) > u32::from(MAX_CHANNELS) {
            return Err(format!(
                "the devices have {inputs} inputs and {outputs} outputs; Lambda runs at most {MAX_CHANNELS} each way"
            ));
        }
    }
    Ok(list)
}

/// Applies one settings change of `HostRequest::Change` to `settings`, or
/// to the plug-in settings `plugins` (`None`: the host runs no plug-ins),
/// with the checks of the command line, for a show on `clock` with the
/// listed `devices`. A block size must be 1 to 1024.
///
/// # Errors
/// The value is not valid; `settings` and `plugins` may hold earlier
/// changes of the same request, so the caller drops them.
pub fn change(
    settings: &mut crate::Settings,
    plugins: &mut Option<PluginSettings>,
    change: &HostChange,
    clock: &ClockSource,
    devices: &[DeviceInfo],
) -> Result<(), String> {
    match change {
        HostChange::Block(frames) => {
            settings.block =
                BlockFrames::new(*frames).ok_or("the block size must be 1 to 1024 frames")?;
        }
        HostChange::MidiInputs(names) => {
            settings.midi_inputs = midi_ports(names)?;
            check_surface(settings)?;
        }
        HostChange::MidiOutputs(names) => {
            settings.midi_outputs = midi_ports(names)?;
            check_surface(settings)?;
        }
        HostChange::Surface(surface) => {
            settings.surface.clone_from(surface);
            check_surface(settings)?;
        }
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
        HostChange::Devices(uids) => {
            settings.devices = extra_devices(&settings.devices, uids, clock, devices)?;
        }
        HostChange::RackFloor {
            platform,
            block,
            floor_us,
        } => {
            let plugins = plugins.as_mut().ok_or(NO_PLUGINS)?;
            plugins.set_floor((*platform).into(), *block, *floor_us)?;
        }
        HostChange::ResetRackFloors => plugins.as_mut().ok_or(NO_PLUGINS)?.table = None,
        HostChange::PluginWorkers(workers) => {
            let plugins = plugins.as_mut().ok_or(NO_PLUGINS)?;
            if !(1..=MAX_WORKER_CAP).contains(workers) {
                return Err(format!(
                    "the plug-in worker cap must be 1 to {MAX_WORKER_CAP}"
                ));
            }
            plugins.max_workers = *workers;
        }
        HostChange::PreampOwner(targets) => {
            if (1..targets.len()).any(|index| targets[..index].contains(&targets[index])) {
                return Err("a preamp target is listed twice".into());
            }
            settings.preamp_owner.clone_from(targets);
        }
        HostChange::DriverOn { .. } | HostChange::DriverSetting { .. } => {
            // They need the packages: the control loop applies them
            // (`preamp::Drivers::change`).
            return Err("only a running host changes preamp drivers".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn device(uid: &str, id: DeviceId, inputs: u32, outputs: u32) -> DeviceInfo {
        DeviceInfo {
            id,
            uid: uid.into(),
            name: format!("{uid} name"),
            input_channels: inputs,
            output_channels: outputs,
            sample_rates: Vec::new(),
            buffer_sizes: None,
            is_default_input: false,
            is_default_output: false,
        }
    }

    fn uids(uids: &[&str]) -> Vec<String> {
        uids.iter().map(|uid| (*uid).to_owned()).collect()
    }

    /// The host refuses an extra device list that would make a wrong or
    /// impossible layout, and keeps stored entries as they were stored, so
    /// the layout does not move.
    #[test]
    fn extra_devices_are_checked_and_keep_their_stored_counts() {
        let clock = ClockSource::Local("interface".into());
        let listed = [
            device("interface", DeviceId::CoreAudio(1), 18, 20),
            device("mic", DeviceId::CoreAudio(2), 1, 0),
            device("loopback", DeviceId::CoreAudio(3), 64, 64),
            device("wide", DeviceId::CoreAudio(4), 100, 2),
        ];
        let list = extra_devices(&[], &uids(&["loopback", "mic"]), &clock, &listed).unwrap();
        assert_eq!(
            list.iter()
                .map(|device| (
                    device.uid.as_str(),
                    device.name.as_str(),
                    device.inputs,
                    device.outputs
                ))
                .collect::<Vec<_>>(),
            [
                ("loopback", "loopback name", 64, 64),
                ("mic", "mic name", 1, 0)
            ]
        );

        // A stored entry keeps its counts and stays while its device is
        // gone or is the clock.
        let mut stored = list.clone();
        stored[0].inputs = 8;
        let gone = [device("interface", DeviceId::CoreAudio(1), 18, 20)];
        assert_eq!(
            extra_devices(&stored, &uids(&["loopback", "mic"]), &clock, &gone).unwrap(),
            stored
        );
        let on_mic = ClockSource::Local("mic".into());
        assert_eq!(
            extra_devices(&stored, &uids(&["mic"]), &on_mic, &listed).unwrap(),
            stored[1..]
        );
        assert_eq!(extra_devices(&stored, &[], &clock, &gone).unwrap(), []);

        for (list, clock, listed, refusal) in [
            (&["mic", "mic"][..], &clock, &listed[..], "twice"),
            (&["interface"], &clock, &listed, "is the clock device"),
            (&["usb"], &clock, &listed, "no audio device"),
            (&["loopback", "wide"], &clock, &listed, "at most 128"),
            (
                &["mic"],
                &ClockSource::Local("jack".into()),
                &[
                    device("jack", DeviceId::Jack, 2, 2),
                    device("mic", DeviceId::CoreAudio(2), 1, 0),
                ],
                "JACK",
            ),
            (
                &["jack"],
                &clock,
                &[device("jack", DeviceId::Jack, 2, 2)],
                "not a Core Audio device",
            ),
        ] {
            let error = extra_devices(&[], &uids(list), clock, listed).unwrap_err();
            assert!(error.contains(refusal), "{list:?}: {error}");
        }
    }
}
