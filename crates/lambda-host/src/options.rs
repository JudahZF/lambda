//! Shared command-line values for host settings.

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
        .filter(|percent| (1..=100).contains(percent))
        .ok_or_else(|| "--budget must be between 1 and 100".into())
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
                    .filter(|&priority1| priority1 < 255)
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
