//! The A&H DT preamp driver program. The host starts it; it serves the
//! host over standard input and output until its input closes.

use std::process::ExitCode;

use ah_dt_driver::{NAME, from_hello};

fn main() -> ExitCode {
    lambda_preamp_driver::run(NAME, env!("CARGO_PKG_VERSION"), from_hello)
}
