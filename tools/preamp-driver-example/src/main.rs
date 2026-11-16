//! The example preamp driver program. The host starts it; it serves the
//! host over standard input and output until its input closes.

use std::process::ExitCode;

use preamp_driver_example::{ExampleDriver, NAME};

fn main() -> ExitCode {
    lambda_preamp_driver::run(NAME, env!("CARGO_PKG_VERSION"), ExampleDriver::from_hello)
}
