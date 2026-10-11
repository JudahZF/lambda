//! Real-time priority of DSP worker threads.

/// The audio block period that the OS schedules a real-time thread for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    /// Frames per block.
    pub frames: u32,
    /// Sample rate in hertz.
    pub rate: u32,
}

/// A request for real-time priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RealTime {
    /// The block period.
    pub period: Period,
    /// The `SCHED_FIFO` level (1 to 99) to ask for on Linux. Workers run
    /// below the I/O thread and the Tunnel socket readers. Other systems
    /// ignore it.
    pub level: u8,
}

/// The priority that a worker thread got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Priority {
    /// The pool did not ask for real-time priority.
    Normal,
    /// The OS gave real-time priority. On Linux, `level` is the granted
    /// `SCHED_FIFO` level; it can be below the level asked for.
    RealTime {
        /// The granted `SCHED_FIFO` level, on Linux only.
        level: Option<u8>,
    },
    /// The OS refused. The worker runs at normal priority.
    Refused {
        /// What the OS said.
        reason: String,
    },
}

/// A real-time promotion of the calling thread. Keep it for the life of the
/// thread.
pub struct Promotion {
    /// What the thread got.
    pub priority: Priority,
    _handle: Option<audio_thread_priority::RtPriorityHandle>,
}

/// Promotes the calling thread to real-time priority. Call it at thread
/// start, never on the real-time path.
///
/// - Linux: `SCHED_FIFO` at `request.level`, or the highest level below it
///   that the system permits (`CAP_SYS_NICE` or `RLIMIT_RTPRIO`).
/// - macOS: `THREAD_TIME_CONSTRAINT_POLICY` with the block period.
///
/// A refusal is not an error: the thread keeps running at normal priority,
/// and [`Promotion::priority`] reports why.
pub fn promote(request: Option<RealTime>) -> Promotion {
    let Some(request) = request else {
        return Promotion {
            priority: Priority::Normal,
            _handle: None,
        };
    };
    match promote_thread(request) {
        Ok((handle, level)) => Promotion {
            priority: Priority::RealTime { level },
            _handle: Some(handle),
        },
        Err(reason) => Promotion {
            priority: Priority::Refused { reason },
            _handle: None,
        },
    }
}

/// Linux: tries the requested level, then each lower one. The crate keeps
/// the level in a global, so a lock keeps two threads from mixing them.
#[cfg(target_os = "linux")]
fn promote_thread(
    request: RealTime,
) -> Result<(audio_thread_priority::RtPriorityHandle, Option<u8>), String> {
    use std::sync::{Mutex, PoisonError};

    static PROMOTING: Mutex<()> = Mutex::new(());
    let _promoting = PROMOTING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut refusal = String::from("no level in 1..=99 asked");
    for level in (1..=request.level.min(99)).rev() {
        audio_thread_priority::set_rt_priority(Some(level));
        match audio_thread_priority::promote_current_thread_to_real_time(
            request.period.frames,
            request.period.rate,
        ) {
            Ok(handle) => return Ok((handle, Some(level))),
            Err(error) => refusal = error.to_string(),
        }
    }
    Err(refusal)
}

/// Other systems: the crate's mechanism, which has no level.
#[cfg(not(target_os = "linux"))]
fn promote_thread(
    request: RealTime,
) -> Result<(audio_thread_priority::RtPriorityHandle, Option<u8>), String> {
    audio_thread_priority::promote_current_thread_to_real_time(
        request.period.frames,
        request.period.rate,
    )
    .map(|handle| (handle, None))
    .map_err(|error| error.to_string())
}
