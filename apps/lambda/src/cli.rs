//! Desktop command-line arguments.

use lambda_host::DataDir;
use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) const HELP: &str = "Lambda

Usage: lambda [--remote host[:port]] [--data-dir D] [--port P]
    [--midi-input NAME ...] [--midi-output NAME ...]
    [--tunnel-interface IPv4[/PREFIX] ...]
    [--aes67-interface IPv4[/PREFIX]] [--aes67-master on|off]
    [--aes67-priority1 N] [--workers N] [--budget PERCENT]
    [--plugin-cores LIST] [--plugin-workers N]
    [--qualify PLATFORM:BLOCK:US ...]
    [--plugin-costs FILE | --plugin-costs-force FILE]
    [--fake-preamps N]

With no --remote, the UI controls its in-process engine.
--remote opens a pinned TLS connection in the background. If pairing is needed,
use the Connect screen to enter the code shown by the remote engine.
The local engine remains available through Use this machine.
--port, --midi-input, --midi-output, --tunnel-interface, the --aes67 options,
--workers and --budget are saved in the data directory settings. MIDI port names
are exact; a MIDI output gets feedback of the bound values. Use lambda-engine midi
to list them. Give at most two Tunnel interfaces, for
paths A and B. AES67 (Linux) needs --aes67-interface. By default the engine may
be the PTP grandmaster at priority1 250; --aes67-master off only follows.
The worker default is performance cores minus one on macOS; budget defaults to 70%.
--plugin-cores (Linux), --plugin-workers, --qualify and --plugin-costs[-force]
are saved in the plug-in settings, as for lambda-engine serve. Use separate ports
and data directories when the desktop and headless engines run on the same machine.
--fake-preamps N is a development option for the in-process engine: N fake remote
preamps (Phonon's ranges) on the first N inputs, to try the preamp controls with no
hardware. It is not saved.
LAMBDA_DATA_DIR overrides the default data directory.";

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub remote: Option<String>,
    pub data: DataDir,
    pub help: bool,
    pub port: Option<u16>,
    pub midi_inputs: Vec<String>,
    pub midi_outputs: Vec<String>,
    pub tunnel_interfaces: Vec<tunnel_types::Interface>,
    pub aes67: lambda_host::options::Aes67Options,
    pub workers: Option<std::num::NonZeroU16>,
    pub budget: Option<u8>,
    pub plugin_cores: Option<Vec<usize>>,
    pub plugin_workers: Option<u16>,
    pub qualify: Vec<lambda_host::plugin_settings::QualifiedBlock>,
    /// A `plugins check` report to import, and true to force foreign reports.
    pub plugin_costs: Option<(PathBuf, bool)>,
    /// Development only: fake preamps on the first inputs.
    pub fake_preamps: Option<u16>,
}

#[allow(clippy::too_many_lines, reason = "one branch per option")]
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut directory = None;
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            options.help = true;
            continue;
        }
        if ![
            "--remote",
            "--data-dir",
            "--port",
            "--midi-input",
            "--midi-output",
            "--tunnel-interface",
            "--workers",
            "--budget",
            "--plugin-cores",
            "--plugin-workers",
            "--qualify",
            "--plugin-costs",
            "--plugin-costs-force",
            "--fake-preamps",
        ]
        .iter()
        .chain(&lambda_host::options::Aes67Options::FLAGS)
        .any(|allowed| flag == *allowed)
        {
            return Err(format!("unknown option {}", flag.to_string_lossy()));
        }
        let value = args
            .next()
            .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{} needs a value", flag.to_string_lossy()))?;
        if let Some(aes67) = lambda_host::options::Aes67Options::FLAGS
            .iter()
            .find(|aes67| flag == **aes67)
        {
            let value = value.to_str().ok_or(format!("{aes67} must be text"))?;
            options.aes67.parse(aes67, value)?;
        } else if flag == "--port" {
            if options.port.is_some() {
                return Err("--port was given more than once".into());
            }
            options.port = Some(
                value
                    .to_str()
                    .and_then(|value| value.parse().ok())
                    .filter(|port| *port != 0)
                    .ok_or("--port must be between 1 and 65535")?,
            );
        } else if flag == "--workers" {
            if options.workers.is_some() {
                return Err("--workers was given more than once".into());
            }
            options.workers = Some(
                value
                    .to_str()
                    .and_then(|text| text.parse().ok())
                    .ok_or("--workers must be between 1 and 65535")?,
            );
        } else if flag == "--budget" {
            if options.budget.is_some() {
                return Err("--budget was given more than once".into());
            }
            options.budget = Some(lambda_host::options::budget(
                value.to_str().ok_or("--budget must be text")?,
            )?);
        } else if flag == "--plugin-cores" {
            if options.plugin_cores.is_some() {
                return Err("--plugin-cores was given more than once".into());
            }
            let text = value.to_str().ok_or("--plugin-cores must be text")?;
            options.plugin_cores = Some(lambda_host::plugin_settings::parse_cores(text)?);
        } else if flag == "--plugin-workers" {
            if options.plugin_workers.is_some() {
                return Err("--plugin-workers was given more than once".into());
            }
            options.plugin_workers = Some(
                value
                    .to_str()
                    .and_then(|text| text.parse::<u16>().ok())
                    .filter(|count| *count > 0)
                    .ok_or("--plugin-workers must be between 1 and 65535")?,
            );
        } else if flag == "--qualify" {
            let text = value.to_str().ok_or("--qualify must be text")?;
            options
                .qualify
                .push(lambda_host::plugin_settings::parse_row(text)?);
        } else if flag == "--plugin-costs" || flag == "--plugin-costs-force" {
            if options.plugin_costs.is_some() {
                return Err("--plugin-costs was given more than once".into());
            }
            options.plugin_costs = Some((PathBuf::from(value), flag == "--plugin-costs-force"));
        } else if flag == "--fake-preamps" {
            if options.fake_preamps.is_some() {
                return Err("--fake-preamps was given more than once".into());
            }
            options.fake_preamps = Some(lambda_host::options::fake_preamps(
                value.to_str().ok_or("--fake-preamps must be text")?,
            )?);
        } else if flag == "--midi-input" || flag == "--midi-output" {
            let name = value
                .into_string()
                .map_err(|_| "a MIDI port name must be text")?;
            let names = if flag == "--midi-input" {
                &mut options.midi_inputs
            } else {
                &mut options.midi_outputs
            };
            lambda_host::options::add_midi_port(names, &name)?;
        } else if flag == "--tunnel-interface" {
            if options.tunnel_interfaces.len() == 2 {
                return Err(lambda_host::options::TUNNEL_PATHS.into());
            }
            options
                .tunnel_interfaces
                .push(lambda_host::options::interface(
                    "--tunnel-interface",
                    value.to_str().ok_or("--tunnel-interface must be text")?,
                )?);
        } else if flag == "--remote" {
            if options.remote.is_some() {
                return Err("--remote was given more than once".into());
            }
            let address = value
                .into_string()
                .map_err(|_| "the remote address must be text")?;
            options.remote = Some(address);
        } else {
            if directory.is_some() {
                return Err("--data-dir was given more than once".into());
            }
            directory = Some(PathBuf::from(value));
        }
    }
    options.data = directory.map_or(DataDir::Default, DataDir::At);
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn desktop_host_inputs_and_admission_options_parse() {
        let options = arguments(&[
            "--midi-input",
            "Faders",
            "--midi-input",
            "Keys",
            "--midi-output",
            "Lamps",
            "--tunnel-interface",
            "10.0.0.2/24",
            "--tunnel-interface",
            "10.1.0.2",
            "--workers",
            "3",
            "--budget",
            "60",
        ])
        .unwrap();
        assert_eq!(options.midi_inputs, vec!["Faders", "Keys"]);
        assert_eq!(options.midi_outputs, vec!["Lamps"]);
        assert_eq!(options.tunnel_interfaces.len(), 2);
        assert_eq!(options.tunnel_interfaces[1].prefix, 24);
        assert_eq!(options.workers.unwrap().get(), 3);
        assert_eq!(options.budget, Some(60));
        let options = arguments(&[
            "--aes67-interface",
            "192.168.10.2/16",
            "--aes67-priority1",
            "100",
        ])
        .unwrap();
        assert_eq!(options.aes67.interface.unwrap().prefix, 16);
        assert_eq!(options.aes67.priority1, Some(100));
        for args in [
            vec!["--workers", "0"],
            vec!["--budget", "0"],
            vec!["--budget", "101"],
            vec!["--workers", "1", "--workers", "2"],
            vec!["--budget", "60", "--budget", "70"],
            vec!["--tunnel-interface", "not-an-address"],
            vec!["--tunnel-interface", "10.0.0.2/33"],
            vec!["--aes67-master", "maybe"],
            vec!["--aes67-priority1", "255"],
            vec![
                "--aes67-interface",
                "10.0.0.2",
                "--aes67-interface",
                "10.0.0.3",
            ],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn local_remote_and_help_modes_parse() {
        assert_eq!(arguments(&[]).unwrap(), Options::default());
        assert_eq!(
            arguments(&["--remote", "[::1]:5190", "--data-dir", "/tmp/lambda"]).unwrap(),
            Options {
                remote: Some("[::1]:5190".into()),
                data: DataDir::At("/tmp/lambda".into()),
                help: false,
                port: None,
                ..Options::default()
            }
        );
        assert!(arguments(&["--help"]).unwrap().help);
        for args in [
            vec!["--remote"],
            vec!["--remote", "--data-dir"],
            vec!["--bogus"],
            vec!["--remote", "a", "--remote", "b"],
            vec!["--data-dir", "a", "--data-dir", "b"],
        ] {
            assert!(arguments(&args).is_err());
        }
    }
}
