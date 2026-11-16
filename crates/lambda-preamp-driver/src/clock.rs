//! The clock of a driver: real time, or real time made faster for tests.

use std::thread;
use std::time::{Duration, Instant};

/// The driver's time. Each time of the protocol (the 2 s life of a set,
/// the 5 s of a state, a box's mutes) is driver time. A real driver runs
/// at scale 1; a test runs its driver faster, so that 2 s of driver time
/// pass in 2 s / scale of real time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    scale: u32,
}

impl Clock {
    /// Real time.
    pub const REAL: Self = Self { scale: 1 };

    /// Driver time that runs `scale` times faster than real time. 0 counts
    /// as 1.
    pub const fn scaled(scale: u32) -> Self {
        Self {
            scale: if scale == 0 { 1 } else { scale },
        }
    }

    /// How many times faster than real time this clock runs.
    pub const fn scale(self) -> u32 {
        self.scale
    }

    /// The driver time since `instant`.
    pub fn since(self, instant: Instant) -> Duration {
        instant.elapsed() * self.scale
    }

    /// The real time of `driver_time`.
    pub fn real(self, driver_time: Duration) -> Duration {
        driver_time / self.scale
    }

    /// Sleeps for `driver_time`.
    pub fn sleep(self, driver_time: Duration) {
        thread::sleep(self.real(driver_time));
    }
}
