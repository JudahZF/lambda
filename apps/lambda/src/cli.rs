//! Desktop command-line arguments.

use lambda_host::DataDir;
use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) const HELP: &str = "Lambda

Usage: lambda [--remote host[:port]] [--data-dir D] [--port P]

With no --remote, the UI controls its in-process engine.
--remote opens a pinned TLS connection in the background. If pairing is needed,
use the Connect screen to enter the code shown by the remote engine.
The local engine remains available through Use this machine.
--port is saved in the data directory settings. Use separate ports and data
directories when the desktop and headless engines run on the same machine.
LAMBDA_DATA_DIR overrides the default data directory.";

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub remote: Option<String>,
    pub data: DataDir,
    pub help: bool,
    pub port: Option<u16>,
}

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut directory = None;
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            options.help = true;
            continue;
        }
        if flag != "--remote" && flag != "--data-dir" && flag != "--port" {
            return Err(format!("unknown option {}", flag.to_string_lossy()));
        }
        let value = args
            .next()
            .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{} needs a value", flag.to_string_lossy()))?;
        if flag == "--port" {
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
    fn local_remote_and_help_modes_parse() {
        assert_eq!(arguments(&[]).unwrap(), Options::default());
        assert_eq!(
            arguments(&["--remote", "[::1]:5190", "--data-dir", "/tmp/lambda"]).unwrap(),
            Options {
                remote: Some("[::1]:5190".into()),
                data: DataDir::At("/tmp/lambda".into()),
                help: false,
                port: None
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
