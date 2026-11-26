//! Headless command-line arguments.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::num::NonZeroU16;
use std::path::PathBuf;

use lambda_host::DataDir;

pub(crate) const HELP: &str = "Lambda engine

Usage:
  lambda-engine serve [--data-dir D] [--port P] [--name N]
      [--workers N] [--budget PERCENT]
      [--midi-input NAME ...] [--midi-output NAME ...]
      [--tunnel-interface IPv4[/PREFIX] ...]
      [--aes67-interface IPv4[/PREFIX]] [--aes67-master on|off] [--aes67-priority1 N]
      [--role standalone|main|backup] [--group N] [--peer HOST[:PORT]]
      [--plugin-cores LIST] [--plugin-workers N] [--qualify PLATFORM:BLOCK:FLOOR_US ...]
      [--plugin-costs REPORT | --plugin-costs-force REPORT]
      [--web DIR] [--fake-preamps N] [--phonon-draft on|off]
  lambda-engine pair [--view | --mix BUS ...] [--data-dir D]
  lambda-engine pair-peer --code DDDDDD [--data-dir D]
  lambda-engine hand-over [--data-dir D]
  lambda-engine protect [--peer-endpoint UUID] [--master IPv4:PORT] [--data-dir D]
  lambda-engine calibrate [--data-dir D]
  lambda-engine devices
  lambda-engine midi
  lambda-engine render --show S --input in.wav --output out.wav [--workers N]
  lambda-engine plugins check DIR [--report FILE] [--block 32,64,128] [--rate HZ]
      [--blocks N] [--timeout SECONDS]

serve runs until Ctrl-C or SIGTERM. In an interactive terminal it prints each new
pairing code. Under systemd it reports readiness and sends watchdog keep-alives.
pair prints a pairing code of the serve that runs with this data directory. Run it as
the engine's user or root. Saved tokens still work. The code pairs a client with full
control; with --view, one that only views; with --mix, one that sets only the sends into
and the fader and mute of these buses (by name; repeat --mix for each bus). A code
that a remote client asks for pairs a client that only views. The budget defaults to 70%.
--port, --name, --midi-input, --midi-output, --tunnel-interface, the --aes67 options,
the role options, --workers and --budget are saved in the data directory settings.
Repeat --midi-input for each input and --midi-output for each output that gets
feedback (the bound values, for motor faders and lamps). midi lists the available
input and output names.
Give one or two --tunnel-interface addresses for paths A and B (default prefix 24).
Tunnel is off until interfaces are configured and the device is adopted.
AES67 (Linux) needs --aes67-interface. By default the engine may be the PTP
grandmaster at priority1 250 (any real grandmaster wins); --aes67-master off
only follows. PTP binds UDP 319 and 320: give the binary CAP_NET_BIND_SERVICE.
Redundancy (Tunnel only): give one engine --role main and the other --role backup,
each with the same --group N and --peer HOST[:PORT] of the other engine. The engine
in control accepts edits; the other follows it. After a takeover the old main follows
the backup by itself. Pair each engine with the other once: lambda-engine pair on one,
then lambda-engine pair-peer --code on the other, as that engine's user. hand-over,
on the engine in control, asks the Tunnel master to switch the group to the other
engine; it is refused while the other engine is not ready.
Plug-ins (Linux and macOS; Windows plug-ins under Wine on Linux only): --plugin-cores
(Linux only, for example 6-11) are the cores for plug-in workers; the DSP threads keep
off them, and racks are refused until they are set. macOS has no core pinning: the
system places the workers, and the default DSP pool leaves one more core for them.
--plugin-workers caps the worker processes of a show (16 by default). Each --qualify
row qualifies native, windows or mixed racks at a block size with a window floor in
microseconds; the rows replace the default table. serve prints the table in use.
--plugin-costs imports the plug-in times of a plugins check report (its JSON, at most
8 MiB, from this machine: the same CPU model and count) as imported costs: admission
then counts them, and a rack that they do not fit is refused. --plugin-costs-force
imports a report of another machine too; its costs are marked foreign. A plug-in that
runs alone in a rack gets a learned cost from the running engine: it is advisory, never
refuses a show, and the host warns when it does not fit. Clear costs in Setup, Plug-ins.
Install plug-ins from the console or over SSH: on Linux into ~/.vst3 of the engine's
user or the Wine prefix in the data directory, on macOS into /Library/Audio/Plug-Ins/VST3
or ~/Library/Audio/Plug-Ins/VST3. Then restart serve. These options are saved too.
--web DIR serves the web client (a directory with index.html and its WebAssembly build)
on the control port: open https://HOST:PORT/ in a browser. It is not saved.
--fake-preamps N is a development option: N fake remote preamps (Phonon's ranges) on
the first N inputs, so that the preamp controls can be tried with no hardware. It is
not saved.
--phonon-draft on is a development option: on the Tunnel clock, the host controls Phonon
preamps over the Tunnel product channel with Lambda's draft schema (namespace 6, not yet
accepted by Tunnel or Phonon; docs/preamp-phonon-draft.md). It is off by default, runs
beside --fake-preamps and the preamp drivers, and is not saved.
protect sets the group on the Tunnel master once, from either engine, as that engine's
user: with --peer-endpoint, the other engine's Lambda outputs ID, which protect with
no options prints on that engine. It keeps the system's other groups. Without --master
it finds the master by mDNS on the Tunnel interface.
calibrate replaces the cost table for the configured device and format.
plugins check scans the .vst3 bundles in DIR (only DIR) and checks each plug-in class
in its own rack, with no audio device: the scan, the load, one block of audio, the
latency, the state size and a save and restore, the editor (Linux, on a private
display) and the worker's time for a block at each --block size (default 64) and
--rate (48000 or 96000, default 48000), over --blocks N blocks (default 2000). Each
plug-in has --timeout seconds (default 120). It prints a table and writes a JSON
report to --report. It exits with 0 when the check ran, also when plug-ins failed.
render writes 32-bit float WAV at the show's rate. It keeps the input duration,
including the engine's leading latency; it does not drain effect tails.
LAMBDA_DATA_DIR overrides the default data directory.";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    /// Boxed: the serve options are much larger than the other commands.
    Serve(Box<Serve>),
    Pair(DataDir, lambda_host::server::local::PairFor),
    PairPeer(DataDir, String),
    HandOver(DataDir),
    Protect(Protect),
    Calibrate(DataDir),
    Devices,
    Midi,
    Render(Render),
    PluginsCheck(PluginsCheck),
}

/// `plugins check`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PluginsCheck {
    pub folder: PathBuf,
    pub report: Option<PathBuf>,
    pub blocks: Vec<u16>,
    pub rate: u32,
    pub block_count: u32,
    pub timeout_seconds: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Serve {
    pub data: DataDir,
    pub port: Option<u16>,
    pub workers: Option<NonZeroU16>,
    pub budget: Option<u8>,
    pub name: Option<String>,
    pub midi_inputs: Vec<String>,
    pub midi_outputs: Vec<String>,
    pub tunnel_interfaces: Vec<tunnel_types::Interface>,
    pub aes67: lambda_host::options::Aes67Options,
    pub role: lambda_host::options::RoleOptions,
    pub plugin_cores: Option<Vec<usize>>,
    pub plugin_workers: Option<u16>,
    pub qualify: Vec<lambda_host::plugin_settings::QualifiedBlock>,
    /// A `plugins check` report to import, and true to import it also
    /// from another machine (`--plugin-costs-force`).
    pub plugin_costs: Option<(PathBuf, bool)>,
    pub web: Option<PathBuf>,
    /// Development only: fake preamps on the first inputs.
    pub fake_preamps: Option<u16>,
    /// Development only: the draft Phonon backend on the Tunnel clock.
    pub phonon_draft: Option<bool>,
}

/// `protect`: without `peer`, print this engine's outputs endpoint.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Protect {
    pub data: DataDir,
    pub peer: Option<tunnel_types::EndpointId>,
    pub master: Option<std::net::SocketAddrV4>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Render {
    pub show: PathBuf,
    pub input: PathBuf,
    pub output: PathBuf,
    pub workers: NonZeroU16,
}

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args: VecDeque<_> = args.into_iter().collect();
    let Some(command) = args.pop_front() else {
        return Ok(Command::Help);
    };
    if command == "--help"
        || command == "-h"
        || args
            .front()
            .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        return Ok(Command::Help);
    }
    match command.to_str() {
        Some("serve") => parse_serve(args).map(|serve| Command::Serve(Box::new(serve))),
        Some("calibrate") => parse_data_dir(args, "calibrate").map(Command::Calibrate),
        Some("pair") => parse_pair(args),
        Some("hand-over") => parse_data_dir(args, "hand-over").map(Command::HandOver),
        Some("pair-peer") => {
            let (mut data, mut code) = (None, None);
            while let Some(flag) = args.pop_front() {
                let value = value(&mut args, &flag)?;
                match flag.to_str() {
                    Some("--data-dir") => unique(&mut data, PathBuf::from(value), "--data-dir")?,
                    Some("--code") => {
                        let text = value.into_string().map_err(|_| "--code must be text")?;
                        unique(&mut code, text, "--code")?;
                    }
                    _ => {
                        return Err(format!(
                            "unknown pair-peer option {}",
                            flag.to_string_lossy()
                        ));
                    }
                }
            }
            Ok(Command::PairPeer(
                data.map_or(DataDir::Default, DataDir::At),
                code.ok_or("pair-peer needs --code, from lambda-engine pair on the other engine")?,
            ))
        }
        Some("protect") => {
            let (mut data, mut peer, mut master) = (None, None, None);
            while let Some(flag) = args.pop_front() {
                let value = value(&mut args, &flag)?;
                let text = value.to_str().unwrap_or_default();
                match flag.to_str() {
                    Some("--data-dir") => unique(&mut data, PathBuf::from(&value), "--data-dir")?,
                    Some("--peer-endpoint") => {
                        let id = endpoint_id(text)
                            .ok_or("--peer-endpoint must be an endpoint ID (a UUID)")?;
                        unique(&mut peer, id, "--peer-endpoint")?;
                    }
                    Some("--master") => {
                        let address = text.parse().map_err(|_| "--master must be IPv4:PORT")?;
                        unique(&mut master, address, "--master")?;
                    }
                    _ => {
                        return Err(format!("unknown protect option {}", flag.to_string_lossy()));
                    }
                }
            }
            Ok(Command::Protect(Protect {
                data: data.map_or(DataDir::Default, DataDir::At),
                peer,
                master,
            }))
        }
        Some("devices") if args.is_empty() => Ok(Command::Devices),
        Some("midi") if args.is_empty() => Ok(Command::Midi),
        Some("render") => {
            let (mut show, mut input, mut output, mut workers) = (None, None, None, None);
            while let Some(flag) = args.pop_front() {
                let value = value(&mut args, &flag)?;
                match flag.to_str() {
                    Some("--show") => unique(&mut show, PathBuf::from(value), "--show")?,
                    Some("--input") => unique(&mut input, PathBuf::from(value), "--input")?,
                    Some("--output") => unique(&mut output, PathBuf::from(value), "--output")?,
                    Some("--workers") => {
                        let count = value
                            .to_str()
                            .and_then(|text| text.parse::<NonZeroU16>().ok())
                            .ok_or("--workers must be between 1 and 65535")?;
                        unique(&mut workers, count, "--workers")?;
                    }
                    _ => return Err(format!("unknown render option {}", flag.to_string_lossy())),
                }
            }
            Ok(Command::Render(Render {
                show: show.ok_or("render needs --show")?,
                input: input.ok_or("render needs --input")?,
                output: output.ok_or("render needs --output")?,
                workers: workers.unwrap_or(NonZeroU16::MIN),
            }))
        }
        Some("plugins") => parse_plugins(args).map(Command::PluginsCheck),
        _ => Err(format!(
            "unknown command or extra arguments: {}",
            command.to_string_lossy()
        )),
    }
}

fn parse_plugins(mut args: VecDeque<OsString>) -> Result<PluginsCheck, String> {
    if args.pop_front().is_none_or(|command| command != "check") {
        return Err("plugins needs a command: plugins check DIR".into());
    }
    let folder = args
        .pop_front()
        .filter(|folder| !folder.to_string_lossy().starts_with("--"))
        .ok_or("plugins check needs a folder: plugins check DIR")?;
    let (mut report, mut blocks, mut rate, mut count, mut timeout) = (None, None, None, None, None);
    while let Some(flag) = args.pop_front() {
        let value = value(&mut args, &flag)?;
        let text = value.to_str().unwrap_or_default();
        match flag.to_str() {
            Some("--report") => unique(&mut report, PathBuf::from(&value), "--report")?,
            Some("--block") => {
                let sizes = (text.split(','))
                    .map(|size| size.trim().parse::<u16>().ok().filter(|size| *size > 0))
                    .collect::<Option<Vec<_>>>()
                    .filter(|sizes| !sizes.is_empty())
                    .ok_or("--block must be block sizes in frames, for example 32,64,128")?;
                unique(&mut blocks, sizes, "--block")?;
            }
            Some("--rate") => {
                let hz = text
                    .parse::<u32>()
                    .ok()
                    .filter(|hz| [48_000, 96_000].contains(hz))
                    .ok_or("--rate must be 48000 or 96000")?;
                unique(&mut rate, hz, "--rate")?;
            }
            Some("--blocks") => {
                let blocks = text
                    .parse::<u32>()
                    .ok()
                    .filter(|blocks| *blocks > 0)
                    .ok_or("--blocks must be a count of blocks")?;
                unique(&mut count, blocks, "--blocks")?;
            }
            Some("--timeout") => {
                let seconds = text
                    .parse::<u64>()
                    .ok()
                    .filter(|seconds| *seconds > 0)
                    .ok_or("--timeout must be seconds")?;
                unique(&mut timeout, seconds, "--timeout")?;
            }
            _ => {
                return Err(format!(
                    "unknown plugins check option {}",
                    flag.to_string_lossy()
                ));
            }
        }
    }
    Ok(PluginsCheck {
        folder: PathBuf::from(folder),
        report,
        blocks: blocks.unwrap_or_else(|| vec![lambda_host::audio::DEFAULT_FRAMES]),
        rate: rate.unwrap_or(48_000),
        block_count: count.unwrap_or(2000),
        timeout_seconds: timeout.unwrap_or(120),
    })
}

/// The options of a command that takes only `--data-dir`.
/// `pair`: the data directory and the client that the code pairs.
fn parse_pair(mut args: VecDeque<OsString>) -> Result<Command, String> {
    use lambda_host::server::local::PairFor;
    let (mut data, mut view, mut buses) = (None, false, Vec::new());
    while let Some(flag) = args.pop_front() {
        match flag.to_str() {
            Some("--view") if !view => view = true,
            Some("--view") => return Err("--view is given twice".into()),
            Some("--mix") => {
                let name = value(&mut args, &flag)?
                    .into_string()
                    .map_err(|_| "--mix must be a bus name")?;
                buses.push(name);
            }
            Some("--data-dir") => unique(
                &mut data,
                PathBuf::from(value(&mut args, &flag)?),
                "--data-dir",
            )?,
            _ => return Err(format!("unknown pair option {}", flag.to_string_lossy())),
        }
    }
    let client = match (view, buses.is_empty()) {
        (false, true) => PairFor::Full,
        (true, true) => PairFor::View,
        (false, false) => PairFor::Mix(buses),
        (true, false) => return Err("give --view or --mix, not both".into()),
    };
    Ok(Command::Pair(
        data.map_or(DataDir::Default, DataDir::At),
        client,
    ))
}

fn parse_data_dir(mut args: VecDeque<OsString>, command: &str) -> Result<DataDir, String> {
    let mut data = None;
    while let Some(flag) = args.pop_front() {
        if flag != "--data-dir" {
            return Err(format!(
                "unknown {command} option {}",
                flag.to_string_lossy()
            ));
        }
        unique(
            &mut data,
            PathBuf::from(value(&mut args, &flag)?),
            "--data-dir",
        )?;
    }
    Ok(data.map_or(DataDir::Default, DataDir::At))
}

#[allow(clippy::too_many_lines, reason = "one short arm per serve option")]
fn parse_serve(mut args: VecDeque<OsString>) -> Result<Serve, String> {
    let mut options = Serve::default();
    let mut data = None;
    while let Some(flag) = args.pop_front() {
        let value = value(&mut args, &flag)?;
        match flag.to_str() {
            Some("--data-dir") => unique(&mut data, PathBuf::from(value), "--data-dir")?,
            Some("--port") => {
                let port = value
                    .to_str()
                    .and_then(|text| text.parse::<u16>().ok())
                    .filter(|port| *port != 0)
                    .ok_or("--port must be between 1 and 65535")?;
                unique(&mut options.port, port, "--port")?;
            }
            Some("--workers") => {
                let count = value
                    .to_str()
                    .and_then(|text| text.parse::<NonZeroU16>().ok())
                    .ok_or("--workers must be between 1 and 65535")?;
                unique(&mut options.workers, count, "--workers")?;
            }
            Some("--budget") => {
                let budget =
                    lambda_host::options::budget(value.to_str().ok_or("--budget must be text")?)?;
                unique(&mut options.budget, budget, "--budget")?;
            }
            Some(flag @ ("--midi-input" | "--midi-output")) => {
                let name = value
                    .into_string()
                    .map_err(|_| format!("{flag} must be text"))?;
                let names = if flag == "--midi-input" {
                    &mut options.midi_inputs
                } else {
                    &mut options.midi_outputs
                };
                lambda_host::options::add_midi_port(names, &name)?;
            }
            Some("--tunnel-interface") => {
                if options.tunnel_interfaces.len() == 2 {
                    return Err(lambda_host::options::TUNNEL_PATHS.into());
                }
                let text = value
                    .to_str()
                    .ok_or("--tunnel-interface must be IPv4[/PREFIX]")?;
                options
                    .tunnel_interfaces
                    .push(lambda_host::options::interface("--tunnel-interface", text)?);
            }
            Some(flag @ ("--aes67-interface" | "--aes67-master" | "--aes67-priority1")) => {
                let value = value.to_str().ok_or(format!("{flag} must be text"))?;
                options.aes67.parse(flag, value)?;
            }
            Some(flag @ ("--role" | "--group" | "--peer")) => {
                let value = value.to_str().ok_or(format!("{flag} must be text"))?;
                options.role.parse(flag, value)?;
            }
            Some("--plugin-cores") => {
                let text = value.to_str().ok_or("--plugin-cores must be text")?;
                let cores = lambda_host::plugin_settings::parse_cores(text)?;
                unique(&mut options.plugin_cores, cores, "--plugin-cores")?;
            }
            Some("--plugin-workers") => {
                let count = value
                    .to_str()
                    .and_then(|text| text.parse::<u16>().ok())
                    .filter(|count| *count > 0)
                    .ok_or("--plugin-workers must be between 1 and 65535")?;
                unique(&mut options.plugin_workers, count, "--plugin-workers")?;
            }
            Some("--qualify") => {
                let text = value.to_str().ok_or("--qualify must be text")?;
                options
                    .qualify
                    .push(lambda_host::plugin_settings::parse_row(text)?);
            }
            Some("--plugin-costs") => unique(
                &mut options.plugin_costs,
                (PathBuf::from(value), false),
                "--plugin-costs",
            )?,
            Some("--plugin-costs-force") => unique(
                &mut options.plugin_costs,
                (PathBuf::from(value), true),
                "--plugin-costs",
            )?,
            Some("--web") => unique(&mut options.web, PathBuf::from(value), "--web")?,
            Some("--fake-preamps") => {
                let text = value.to_str().ok_or("--fake-preamps must be text")?;
                let count = lambda_host::options::fake_preamps(text)?;
                unique(&mut options.fake_preamps, count, "--fake-preamps")?;
            }
            Some("--phonon-draft") => {
                let on = (value
                    .to_str()
                    .and_then(|text| ["off", "on"].iter().position(|w| *w == text)))
                .ok_or("--phonon-draft must be on or off")?;
                unique(&mut options.phonon_draft, on == 1, "--phonon-draft")?;
            }
            Some("--name") => {
                let name = value.into_string().map_err(|_| "--name must be text")?;
                lambda_host::options::name(&name)?;
                unique(&mut options.name, name, "--name")?;
            }
            _ => return Err(format!("unknown serve option {}", flag.to_string_lossy())),
        }
    }
    options.data = data.map_or(DataDir::Default, DataDir::At);
    options.role.role()?;
    Ok(options)
}

/// An endpoint ID from its UUID text: 32 hex digits, hyphens allowed.
fn endpoint_id(text: &str) -> Option<tunnel_types::EndpointId> {
    let digits: Vec<u8> = text
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
        .collect::<Option<_>>()?;
    let bytes: Vec<u8> = digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair[1])
        .collect();
    (digits.len() == 32)
        .then(|| bytes.try_into().ok())
        .flatten()
        .map(tunnel_types::EndpointId)
}

fn value(args: &mut VecDeque<OsString>, flag: &OsString) -> Result<OsString, String> {
    args.pop_front()
        .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
        .ok_or_else(|| format!("{} needs a value", flag.to_string_lossy()))
}

fn unique<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{flag} was given more than once"));
    }
    *slot = Some(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_host::server::local::PairFor;

    fn arguments(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn serve_admission_options_parse_and_reject_invalid_limits() {
        let Command::Serve(options) =
            arguments(&["serve", "--workers", "3", "--budget", "60"]).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(options.workers.unwrap().get(), 3);
        assert_eq!(options.budget, Some(60));
        for args in [
            vec!["serve", "--workers", "0"],
            vec!["serve", "--budget", "0"],
            vec!["serve", "--budget", "101"],
            vec!["serve", "--workers", "1", "--workers", "2"],
            vec!["serve", "--budget", "60", "--budget", "70"],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn plugin_options_parse_and_reject_invalid_values() {
        let Command::Serve(options) = arguments(&[
            "serve",
            "--plugin-cores",
            "6-7",
            "--plugin-workers",
            "4",
            "--qualify",
            "native:32:100",
            "--qualify",
            "mixed:128:367",
        ])
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(options.plugin_cores, Some(vec![6, 7]));
        assert_eq!(options.plugin_workers, Some(4));
        assert_eq!(options.qualify.len(), 2);
        for args in [
            vec!["serve", "--plugin-cores", "x"],
            vec!["serve", "--plugin-workers", "0"],
            vec!["serve", "--qualify", "native:32"],
            vec!["serve", "--plugin-cores", "1", "--plugin-cores", "2"],
            vec!["serve", "--plugin-costs", "a", "--plugin-costs-force", "b"],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
        let Command::Serve(forced) =
            arguments(&["serve", "--plugin-costs-force", "r.json"]).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(forced.plugin_costs, Some(("r.json".into(), true)));
    }

    #[test]
    fn commands_parse_options_and_defaults() {
        assert_eq!(arguments(&[]).unwrap(), Command::Help);
        assert_eq!(arguments(&["devices"]).unwrap(), Command::Devices);
        assert_eq!(
            arguments(&["calibrate", "--data-dir", "/tmp/show"]).unwrap(),
            Command::Calibrate(DataDir::At("/tmp/show".into()))
        );
        assert_eq!(
            arguments(&["pair"]).unwrap(),
            Command::Pair(DataDir::Default, PairFor::Full)
        );
        assert_eq!(
            arguments(&["pair", "--mix", "Drums", "--mix", "Bass IEM"]).unwrap(),
            Command::Pair(
                DataDir::Default,
                PairFor::Mix(vec!["Drums".into(), "Bass IEM".into()])
            )
        );
        assert_eq!(
            arguments(&[
                "serve",
                "--name",
                "Rack",
                "--port",
                "5191",
                "--data-dir",
                "/tmp/rack"
            ])
            .unwrap(),
            Command::Serve(Box::new(Serve {
                data: DataDir::At("/tmp/rack".into()),
                port: Some(5191),
                name: Some("Rack".into()),
                ..Serve::default()
            }))
        );
        assert_eq!(
            arguments(&["render", "--show", "s", "--input", "i", "--output", "o"]).unwrap(),
            Command::Render(Render {
                show: "s".into(),
                input: "i".into(),
                output: "o".into(),
                workers: NonZeroU16::MIN
            })
        );
    }

    #[test]
    fn invalid_or_duplicate_options_are_not_ignored() {
        for args in [
            vec!["serve", "--port", "0"],
            vec!["serve", "--port", "65536"],
            vec!["serve", "--port", "5190", "--port", "5191"],
            vec!["serve", "--name"],
            vec!["serve", "--name", "bad\nname"],
            vec!["devices", "extra"],
            vec!["calibrate", "--port", "5190"],
            vec!["pair", "--port", "5190"],
            vec!["pair", "--view", "--mix", "Drums"],
            vec!["render", "--show", "s", "--input", "i"],
            vec![
                "render",
                "--show",
                "s",
                "--input",
                "i",
                "--output",
                "o",
                "--workers",
                "0",
            ],
            vec![
                "render", "--show", "s", "--show", "s", "--input", "i", "--output", "o",
            ],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
    }
    #[test]
    fn midi_and_tunnel_options_are_explicit_and_repeatable() {
        assert_eq!(arguments(&["midi"]).unwrap(), Command::Midi);
        let Command::Serve(options) = arguments(&[
            "serve",
            "--midi-input",
            "Faders",
            "--midi-input",
            "Keys",
            "--midi-output",
            "Faders",
            "--midi-output",
            "Faders",
            "--tunnel-interface",
            "10.0.0.2/24",
            "--tunnel-interface",
            "10.1.0.2",
        ])
        .unwrap() else {
            panic!("expected serve")
        };
        assert_eq!(options.midi_inputs, vec!["Faders", "Keys"]);
        assert_eq!(options.midi_outputs, vec!["Faders"]);
        assert!(arguments(&["serve", "--midi-output", ""]).is_err());
        assert_eq!(options.tunnel_interfaces.len(), 2);
        assert_eq!(options.tunnel_interfaces[1].prefix, 24);
        for address in ["not-an-address", "10.0.0.2/33"] {
            assert!(arguments(&["serve", "--tunnel-interface", address]).is_err());
            assert!(arguments(&["serve", "--aes67-interface", address]).is_err());
        }
        let Command::Serve(options) = arguments(&[
            "serve",
            "--aes67-interface",
            "10.2.0.2",
            "--aes67-master",
            "off",
        ])
        .unwrap() else {
            panic!("expected serve")
        };
        assert_eq!(options.aes67.master, Some(false));
        assert!(arguments(&["serve", "--aes67-master", "off", "--aes67-master", "on"]).is_err());
    }

    #[test]
    fn role_options_need_their_group_and_peer() {
        for (side, flag) in [
            (lambda_host::tunnel::protect::Side::Main, "main"),
            (lambda_host::tunnel::protect::Side::Backup, "backup"),
        ] {
            let Command::Serve(options) = arguments(&[
                "serve",
                "--role",
                flag,
                "--group",
                "7",
                "--peer",
                "10.0.0.10:5190",
            ])
            .unwrap() else {
                panic!("expected serve")
            };
            assert_eq!(
                options.role.role().unwrap(),
                Some(lambda_host::redundancy::Role::Protected {
                    group: NonZeroU16::new(7).unwrap(),
                    side,
                    peer: Some("10.0.0.10:5190".into()),
                })
            );
        }
        for args in [
            vec!["serve", "--role", "main", "--peer", "p"],
            vec!["serve", "--role", "main", "--group", "7"],
            vec!["serve", "--role", "backup", "--group", "7"],
            vec!["serve", "--role", "standalone", "--group", "7"],
            vec!["serve", "--role", "standalone", "--peer", "p"],
            vec!["serve", "--group", "7"],
            vec!["serve", "--role", "main", "--group", "0", "--peer", "p"],
            vec!["serve", "--role", "spare"],
            vec!["serve", "--main", "m"],
            vec!["pair-peer"],
            vec!["rejoin"],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
        assert_eq!(
            arguments(&["pair-peer", "--code", "123456"]).unwrap(),
            Command::PairPeer(DataDir::Default, "123456".into())
        );
        assert_eq!(
            arguments(&["hand-over"]).unwrap(),
            Command::HandOver(DataDir::Default)
        );
    }

    /// `plugins check DIR` defaults to the engine's block size at 48 kHz and
    /// takes a list of block sizes.
    #[test]
    fn plugins_check_takes_a_folder_block_sizes_and_a_rate() {
        let Command::PluginsCheck(check) = arguments(&["plugins", "check", "/p"]).unwrap() else {
            panic!("not plugins check");
        };
        assert_eq!(check.folder, PathBuf::from("/p"));
        assert_eq!(
            (check.blocks, check.rate, check.report),
            (vec![lambda_host::audio::DEFAULT_FRAMES], 48_000, None)
        );
        let Command::PluginsCheck(check) = arguments(&[
            "plugins",
            "check",
            "/p",
            "--block",
            "32,64,128",
            "--rate",
            "96000",
            "--report",
            "r.json",
        ])
        .unwrap() else {
            panic!("not plugins check");
        };
        assert_eq!((check.blocks, check.rate), (vec![32, 64, 128], 96_000));
        assert_eq!(check.report, Some(PathBuf::from("r.json")));
        for args in [
            vec!["plugins"],
            vec!["plugins", "check"],
            vec!["plugins", "check", "--block", "64"],
            vec!["plugins", "check", "/p", "--block", "64,x"],
            vec!["plugins", "check", "/p", "--rate", "44100"],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
    }

    /// The operator copies the other engine's endpoint ID as protect
    /// prints it: a UUID.
    #[test]
    fn protect_takes_the_other_engine_endpoint_and_a_master() {
        let id = "01934b2c-7e3f-7a10-8b2c-0123456789ab";
        let Command::Protect(protect) = arguments(&[
            "protect",
            "--peer-endpoint",
            id,
            "--master",
            "10.0.0.1:1337",
        ])
        .unwrap() else {
            panic!("not protect");
        };
        let peer = protect.peer.unwrap();
        assert_eq!(peer.to_string(), id);
        assert_eq!(protect.master, Some("10.0.0.1:1337".parse().unwrap()));
        assert_eq!(
            arguments(&["protect"]).unwrap(),
            Command::Protect(Protect {
                data: DataDir::Default,
                peer: None,
                master: None,
            })
        );
        for args in [
            vec!["protect", "--peer-endpoint", "01934b2c"],
            vec![
                "protect",
                "--peer-endpoint",
                "zz934b2c-7e3f-7a10-8b2c-0123456789ab",
            ],
            vec!["protect", "--master", "host"],
        ] {
            assert!(arguments(&args).is_err(), "{args:?}");
        }
    }
}
