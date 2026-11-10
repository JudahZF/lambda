//! Serves the web client from an engine on loopback, for work on the web
//! client (`apps/lambda-web`): the host, the TLS server on 127.0.0.1 with
//! the web files, no DNS-SD, and each pairing code on stdout.
//!
//! ```sh
//! nix build .#lambda-web -o /tmp/lambda-web
//! JACK_DEFAULT_SERVER=no-such-server \
//!   cargo run -p lambda-host --example web_serve -- /tmp/web-data /tmp/lambda-web 5291
//! ```
//!
//! Then open `https://127.0.0.1:5291/` and accept the engine's certificate.
//! `JACK_DEFAULT_SERVER` must name a JACK server: a private one, or one that
//! does not run (the engine then runs without audio). Never the user's.
//! On macOS the default Core Audio device exists, and a new data directory
//! gets a show on it: write a running show first (the `starter_show`
//! example of `lambda-model`).

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, DataDir, Host, HostConfig};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (Some(data), Some(web)) = (args.first(), args.get(1)) else {
        eprintln!("usage: web_serve DATA_DIR WEB_DIR [PORT]");
        return ExitCode::FAILURE;
    };
    if env::var_os("JACK_DEFAULT_SERVER").is_none() {
        eprintln!("set JACK_DEFAULT_SERVER to a private or absent JACK server");
        return ExitCode::FAILURE;
    }
    let port = args.get(2).and_then(|port| port.parse().ok()).unwrap_or(0);
    match serve(PathBuf::from(data), PathBuf::from(web), port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("web_serve: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(data: PathBuf, web: PathBuf, port: u16) -> Result<(), Box<dyn std::error::Error>> {
    let host = Host::start(HostConfig {
        data: DataDir::At(data),
        calibration: Calibration::Never,
        ..HostConfig::default()
    })?;
    let server = Server::start(
        host.hub(),
        ServerConfig {
            bind: std::net::Ipv4Addr::LOCALHOST,
            advertise: false,
            pairing: true,
            data_dir: host.paths().root().to_owned(),
            port,
            engine_name: host.settings().name.clone(),
            engine_id: host.settings().engine,
            web: Some(web),
        },
    )?;
    println!("https://127.0.0.1:{}/", server.local_addr().port());
    while server.is_running() {
        if let Some(prompt) = server.recv_pairing_timeout(Duration::from_millis(200)) {
            println!("pairing code {} for {}", prompt.code, prompt.client_name);
        }
    }
    host.shutdown();
    Ok(())
}
