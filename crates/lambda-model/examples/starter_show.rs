//! Writes a starter show to a file: a show for `lambda-engine render`, or
//! the running show of a data directory (`<data>/shows/running.show`)
//! before the first start of a host.
//!
//! ```sh
//! cargo run -p lambda-model --example starter_show -- \
//!     front-of-house 1 2 offline show.show --raise
//! cargo run -p lambda-model --example starter_show -- \
//!     main-only 0 2 BuiltInSpeakerDevice data/shows/running.show
//! ```
//!
//! The arguments are the starter (`empty`, `main-only`, `front-of-house`
//! or `monitors`), the input and output counts, the UID of the show's
//! local device, and the file. The show runs at 48 kHz. Starter channels
//! start with their fader off; `--raise` sets the fader of channel 1 to
//! 0 dB.

use std::process::ExitCode;

use lambda_model::{ClockSource, SampleRate, Show, ShowId, Starter, cbor};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("starter_show: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [starter, inputs, outputs, device, file, rest @ ..] = args.as_slice() else {
        return Err(
            "usage: starter_show <starter> <inputs> <outputs> <device-uid> <file> \
                    [--raise]"
                .into(),
        );
    };
    let starter = match starter.as_str() {
        "empty" => Starter::Empty,
        "main-only" => Starter::MainOnly,
        "front-of-house" => Starter::FrontOfHouse,
        "monitors" => Starter::Monitors,
        other => return Err(format!("unknown starter {other}")),
    };
    let count = |text: &str| text.parse::<u16>().map_err(|e| format!("{text}: {e}"));
    let raise = match rest {
        [] => false,
        [flag] if flag == "--raise" => true,
        _ => return Err(format!("unknown options {rest:?}")),
    };
    let mut show = Show::new(
        ShowId::generate(),
        "Starter show",
        SampleRate::Hz48000,
        ClockSource::Local(device.clone()),
    );
    starter
        .edits(count(inputs)?, count(outputs)?)
        .and_then(|edits| show.apply(&edits))
        .map_err(|e| e.to_string())?;
    if raise {
        show.channels
            .first_mut()
            .ok_or("--raise needs a channel")?
            .fader_db = 0.0;
    }
    std::fs::write(file, cbor::encode(&show)).map_err(|e| format!("{file}: {e}"))?;
    println!(
        "{file}: {} channels, {} buses, clock {device}",
        show.channels.len(),
        show.buses.len()
    );
    Ok(())
}
