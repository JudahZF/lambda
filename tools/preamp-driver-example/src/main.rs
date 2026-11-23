//! The example preamp driver program. The host starts it; it serves the
//! host over standard input and output until its input closes. With the
//! file `STAY_FILE` in its working directory it then stays until it is
//! killed: a test of a host that must not leave it running.

use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use preamp_driver_example::{ExampleDriver, NAME, STAY_FILE};

fn main() -> ExitCode {
    let stay = Path::new(STAY_FILE).exists();
    let code =
        lambda_preamp_driver::run(NAME, env!("CARGO_PKG_VERSION"), ExampleDriver::from_hello);
    if stay {
        loop {
            thread::sleep(Duration::from_hours(1));
        }
    }
    code
}
