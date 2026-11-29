//! The A&H DT preamp driver program. The host starts it with no arguments;
//! it serves the host over standard input and output until its input
//! closes.
//!
//! `ah-dt-driver dante [DT name]` is a probe for a person: it lists the
//! Dante devices on the network, their receive subscriptions with the raw
//! ARC bytes, and the receiver channels that carry each input of the DT.

use std::process::ExitCode;
use std::time::Duration;

use ah_dt_driver::arc::{self, Client, RX_CHANNELS};
use ah_dt_driver::{NAME, from_hello};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => lambda_preamp_driver::run(NAME, env!("CARGO_PKG_VERSION"), from_hello),
        Some("dante") => match probe(args.get(1).map_or("WB-DT168", String::as_str)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{NAME}: {error}");
                ExitCode::FAILURE
            }
        },
        Some(other) => {
            eprintln!("{NAME}: unknown command {other:?}. Use no arguments, or: dante [DT name]");
            ExitCode::from(2)
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn probe(dt_name: &str) -> Result<(), String> {
    println!("Looking for Dante devices for 3 s...");
    let devices = arc::discover(Duration::from_secs(3))?;
    if devices.is_empty() {
        return Err("no Dante device answered mDNS".into());
    }
    let mut client = Client::open()?;
    let mut receivers = Vec::new();
    for device in &devices {
        println!("\n{} at {}", device.name, device.arc);
        match client.ask(device.arc, RX_CHANNELS, 1) {
            Ok(page) => println!("  raw RX page 1: {}", hex(&page)),
            Err(error) => println!("  {error}"),
        }
        match client.rx_channels(device.arc) {
            Ok(channels) => {
                let subscribed: Vec<_> = (channels.iter())
                    .filter_map(|channel| Some((channel, channel.source.as_ref()?)))
                    .collect();
                println!(
                    "  {} RX channels, {} subscribed",
                    channels.len(),
                    subscribed.len()
                );
                for (channel, (tx_channel, tx_device)) in subscribed {
                    println!(
                        "  RX {:>3} {:<16} <- {tx_channel}@{tx_device}",
                        channel.number, channel.name
                    );
                }
                receivers.push((device.name.clone(), channels));
            }
            Err(error) => println!("  RX channels: {error}"),
        }
    }
    let Some(dt) = devices.iter().find(|device| device.name == dt_name) else {
        return Err(format!("{dt_name} was not found; give its Dante name"));
    };
    let names = client.tx_names(dt.arc)?;
    let mut sorted: Vec<_> = names.iter().collect();
    sorted.sort_by_key(|(name, number)| (**number, (*name).clone()));
    println!("\n{dt_name} TX names:");
    for (name, number) in sorted {
        println!("  {number:>2} {name}");
    }
    let routes = arc::routes(
        dt_name,
        &names,
        (receivers.iter()).map(|(name, channels)| (name.as_str(), channels.as_slice())),
    );
    println!("\nRoutes from {dt_name}:");
    if routes.is_empty() {
        println!("  none");
    }
    for route in routes {
        println!(
            "  In {:>2} -> {} RX {}",
            route.input, route.receiver, route.channel
        );
    }
    Ok(())
}
