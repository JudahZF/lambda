//! Local device I/O through quanta-audio-io, and the [`Clock`] contract that
//! every clock source (a local device, Tunnel or AES67) implements.
//!
//! A clock calls [`IoSide::process`] once per block from its I/O thread. The
//! host opens the clock first, reads its format ([`ClockInfo`]), starts an
//! engine for that format, and then gives the engine's [`IoSide`] to the
//! clock with [`Clock::start`].

use std::sync::Arc;

use lambda_engine::exec::{Period, RealTime, WorkerHooks};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::runtime::{IoBlock, IoSide};
use lambda_model::{ClockSource, SampleRate};
use lambda_protocol::{Backend, BackendKind};
use quanta_audio_io::{
    AudioBlock, Callback, Counters, DeviceId, DeviceInfo, FailureReason, MAX_CHANNELS, PortNames,
    Stream, StreamConfig, StreamState, Workgroup, WorkgroupMembership,
};
use rtrb::{Consumer, Producer, RingBuffer};

/// The default buffer size that the host asks a device for, in frames. The
/// settings change it. JACK ignores it: the server owns its buffer size.
pub const DEFAULT_FRAMES: u16 = 64;

/// The `SCHED_FIFO` level of the DSP workers when the device gives no I/O
/// priority to stay below (macOS, where the workgroup does the job).
pub const DEFAULT_WORKER_LEVEL: u8 = 70;

const MS_48K: BlockFrames = match BlockFrames::new(48) {
    Some(block) => block,
    None => panic!("48 frames is a valid block"),
};

const MS_96K: BlockFrames = match BlockFrames::new(96) {
    Some(block) => block,
    None => panic!("96 frames is a valid block"),
};

/// The engine format of an AES67 show: 1 ms blocks at the show rate and
/// 128 AES67 inputs and outputs
/// ([`lambda_model::AES67_CHANNELS`]).
pub(crate) fn aes67_format(rate: SampleRate) -> (BlockFrames, IoChannels) {
    let block = match rate {
        SampleRate::Hz48000 => MS_48K,
        SampleRate::Hz96000 => MS_96K,
    };
    let io = IoChannels {
        inputs: lambda_model::AES67_CHANNELS,
        outputs: lambda_model::AES67_CHANNELS,
    };
    (block, io)
}

/// The fixed format of a running clock and the facts that the host reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockInfo {
    /// The clock source, as a show names it.
    pub source: ClockSource,
    /// The backend kind.
    pub backend: BackendKind,
    /// The device's display name.
    pub device: String,
    /// The system rate.
    pub rate: SampleRate,
    /// The block size.
    pub block: BlockFrames,
    /// The I/O channels that the engine gets.
    pub io: IoChannels,
    /// The capture latency that the device reports, in frames.
    pub input_latency: u32,
    /// The playback latency that the device reports, in frames.
    pub output_latency: u32,
    /// The real-time priority of the I/O thread, if the backend reports one.
    pub io_priority: Option<i32>,
    /// The JACK port names of the engine, in channel order. Empty for other
    /// backends.
    pub ports: PortNames,
}

impl ClockInfo {
    /// The real-time request for the DSP lead and helpers: below the I/O
    /// thread and above normal threads.
    ///
    /// - macOS: always real time; the workgroup orders the threads.
    /// - Linux: below the I/O thread and Tunnel precise readers, or normal
    ///   priority if the I/O thread is not real time.
    pub fn worker_realtime(&self) -> Option<RealTime> {
        let period = Period {
            frames: u32::from(self.block.get()),
            rate: self.rate.hz(),
        };
        let level = if cfg!(target_os = "macos") {
            Some(DEFAULT_WORKER_LEVEL)
        } else {
            self.io_priority
                .and_then(|priority| priority.checked_sub(1))
                .and_then(|priority| u8::try_from(priority).ok())
                .filter(|&level| level >= 1)
                .map(|level| {
                    // Tunnel precise readers use FIFO 70 in the pinned backend.
                    let cap = if self.backend == BackendKind::Tunnel {
                        69
                    } else {
                        98
                    };
                    level.min(cap)
                })
        };
        level.map(|level| RealTime { period, level })
    }
}

/// Why a clock stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockFailure {
    /// The device stream latched a failure.
    Device(FailureReason),
    /// The device changed its block size; the engine's block is fixed.
    BlockChanged(u32),
}

/// The counters of a clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockCounters {
    /// Blocks delivered.
    pub blocks: u64,
    /// Device xruns or overloads.
    pub xruns: u64,
    /// Why the clock stopped, or `None` while it runs.
    pub failure: Option<ClockFailure>,
}

/// A clock source could not open or start.
#[derive(Debug, thiserror::Error)]
pub enum ClockError {
    /// No device has the name that the show uses.
    #[error("no audio device is named {0:?}")]
    DeviceMissing(String),
    /// The device has no input and no output channel.
    #[error("the audio device {0:?} has no channels")]
    NoChannels(String),
    /// The device runs at a rate that Lambda does not run.
    #[error("the device runs at {0} Hz; Lambda runs at 48 or 96 kHz")]
    UnsupportedRate(u32),
    /// The clock runs at another rate than the show. A JACK server and a
    /// Tunnel system each have one rate, so the host does not change it.
    #[error(
        "the clock runs at {} Hz and the show at {} Hz: set the device or the Tunnel system to the show rate, or change the show rate",
        .clock.hz(),
        .show.hz()
    )]
    RateMismatch {
        /// The clock rate.
        clock: SampleRate,
        /// The show rate.
        show: SampleRate,
    },
    /// The device block size is outside `1..=MAX_BLOCK_FRAMES`.
    #[error("the device block size is {0} frames; Lambda runs 1 to 1024")]
    UnsupportedBlock(u32),
    /// No JACK server runs (Linux).
    #[error(
        "no JACK server is running: start one, or on a PipeWire desktop start Lambda with pw-jack"
    )]
    NoServer,
    /// The JACK server stopped. The host opens a new clock when it returns.
    #[error("the JACK server stopped; audio resumes when it returns")]
    ServerStopped,
    /// The device layer failed.
    #[error(transparent)]
    Device(quanta_audio_io::Error),
    /// Tunnel needs explicit network interfaces in the settings.
    #[error("Tunnel needs --tunnel-interface IPv4[/PREFIX] in the host settings")]
    TunnelUnavailable,
    /// Tunnel has not been adopted or has not started audio cycles.
    #[error("Tunnel is waiting for adoption and audio cycles")]
    TunnelWaiting,
    /// The Tunnel device did not start.
    #[error(transparent)]
    Tunnel(#[from] crate::tunnel::TunnelError),
    /// The network thread has not taken earlier engine attachments.
    #[error("Tunnel is busy; the host will retry the engine attachment")]
    TunnelBusy,
    /// AES67 needs an explicit network interface in the settings.
    #[error("AES67 needs --aes67-interface IPv4[/PREFIX] in the host settings")]
    Aes67Unavailable,
    /// This platform has no AES67 I/O yet: it runs on Linux only.
    #[error("AES67 runs only on Linux in this Lambda version")]
    Aes67Unsupported,
    /// The AES67 I/O did not start.
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    Aes67(#[from] crate::aes67::Aes67Error),
    /// The AES67 block thread has not taken earlier engine attachments.
    #[error("AES67 is busy; the host will retry the engine attachment")]
    Aes67Busy,
}

/// A clock source: it drives the engine's [`IoSide`] once per block.
///
/// The host opens a clock, reads [`Clock::info`], starts an engine for that
/// format, then calls [`Clock::start`]. It drops the clock to stop it. A
/// dropped clock must stop calling the I/O side before it drops it.
pub trait Clock: Send {
    /// The fixed format of this clock.
    fn info(&self) -> &ClockInfo;

    /// The audio workgroup that the DSP threads join, if any.
    fn workgroup(&self) -> Option<Arc<Workgroup>>;

    /// Gives the engine's I/O side to the clock and starts the blocks.
    ///
    /// # Errors
    ///
    /// The clock could not start.
    fn start(&mut self, io: IoSide) -> Result<(), ClockError>;

    /// Reads the counters. Control thread, about once a second.
    fn counters(&self) -> ClockCounters;

    /// True when the clock already knows that the session must restart,
    /// so the host checks it now and not at the next check. Control
    /// thread, at each pass: it must be cheap.
    fn failed(&self) -> bool {
        false
    }
}

impl From<quanta_audio_io::Error> for ClockError {
    fn from(error: quanta_audio_io::Error) -> Self {
        match error {
            quanta_audio_io::Error::ServerUnavailable => Self::NoServer,
            quanta_audio_io::Error::StreamFailed(FailureReason::ServerShutdown) => {
                Self::ServerStopped
            }
            error => Self::Device(error),
        }
    }
}

/// A local device stream as the engine's clock.
pub struct DeviceClock {
    stream: Stream,
    counters: Counters,
    io: Producer<IoSide>,
    workgroup: Option<Arc<Workgroup>>,
    info: ClockInfo,
}

impl DeviceClock {
    /// Opens the device whose stable name (UID, or JACK server name) is
    /// `name`, with all its channels up to [`MAX_CHANNELS`], connected to
    /// its physical ports, and asks for `block` frames per buffer (JACK
    /// keeps its own). It asks for `rate`; if the device runs at
    /// another rate that Lambda supports (JACK owns its rate), it opens at
    /// that rate. The stream stays stopped until [`Clock::start`].
    ///
    /// DSP threads share an owned workgroup for their whole life.
    ///
    /// # Errors
    ///
    /// The device is missing, has an unsupported format, or did not open.
    pub fn open(name: &str, rate: SampleRate, block: BlockFrames) -> Result<Self, ClockError> {
        let device = quanta_audio_io::enumerate_devices()?
            .into_iter()
            .find(|device| device.uid == name)
            .ok_or_else(|| ClockError::DeviceMissing(name.to_owned()))?;
        let config = StreamConfig {
            device: Some(device.id),
            sample_rate: rate.hz(),
            frames_per_buffer: u32::from(block.get()),
            input_channels: capped(device.input_channels),
            output_channels: capped(device.output_channels),
            auto_connect: true,
        };
        if config.input_channels == 0 && config.output_channels == 0 {
            return Err(ClockError::NoChannels(name.to_owned()));
        }
        let (stream, io) = match open_stream(config) {
            Err(quanta_audio_io::Error::SampleRateMismatch { actual, .. }) => {
                SampleRate::try_from(actual).map_err(|_| ClockError::UnsupportedRate(actual))?;
                open_stream(StreamConfig {
                    sample_rate: actual,
                    ..config
                })?
            }
            opened => opened?,
        };
        Self::new(stream, io, device)
    }

    fn new(stream: Stream, io: Producer<IoSide>, device: DeviceInfo) -> Result<Self, ClockError> {
        let actual = stream.info();
        let rate = SampleRate::try_from(actual.sample_rate)
            .map_err(|_| ClockError::UnsupportedRate(actual.sample_rate))?;
        let block = u16::try_from(actual.frames_per_buffer)
            .ok()
            .and_then(BlockFrames::new)
            .ok_or(ClockError::UnsupportedBlock(actual.frames_per_buffer))?;
        let ports = stream.port_names().clone();
        let info = ClockInfo {
            source: ClockSource::Local(device.uid),
            backend: backend_kind(device.id),
            device: device.name,
            rate,
            block,
            io: IoChannels {
                inputs: capped(device.input_channels),
                outputs: capped(device.output_channels),
            },
            input_latency: actual.input_latency.maximum_frames,
            output_latency: actual.output_latency.maximum_frames,
            io_priority: stream.real_time_priority(),
            ports,
        };
        // A missing workgroup only costs scheduling quality, not audio.
        let workgroup = stream.workgroup().ok().flatten().map(Arc::new);
        Ok(Self {
            counters: stream.counters(),
            stream,
            io,
            workgroup,
            info,
        })
    }
}

impl Clock for DeviceClock {
    fn info(&self) -> &ClockInfo {
        &self.info
    }

    fn workgroup(&self) -> Option<Arc<Workgroup>> {
        self.workgroup.clone()
    }

    fn start(&mut self, io: IoSide) -> Result<(), ClockError> {
        // The ring has room for one I/O side, and a clock gets only one.
        if self.io.push(io).is_err() {
            unreachable!("a device clock starts once");
        }
        self.stream.start().map_err(ClockError::from)
    }

    fn counters(&self) -> ClockCounters {
        let snapshot = self.counters.snapshot();
        let failure = match snapshot.state {
            StreamState::Failed(reason) => Some(ClockFailure::Device(reason)),
            StreamState::Running | StreamState::Stopped => {
                let frames = self.stream.info().frames_per_buffer;
                (frames != u32::from(self.info.block.get()))
                    .then_some(ClockFailure::BlockChanged(frames))
            }
        };
        ClockCounters {
            blocks: snapshot.callbacks,
            xruns: snapshot.xruns,
            failure,
        }
    }
}

/// The device callback. It takes the engine's I/O side from a ring at its
/// first block and then runs it once per block.
struct DeviceCallback {
    io: Option<IoSide>,
    incoming: Consumer<IoSide>,
}

impl Callback for DeviceCallback {
    fn process(&mut self, block: AudioBlock<'_>) {
        if self.io.is_none() {
            self.io = self.incoming.pop().ok();
        }
        if let Some(io) = &mut self.io {
            io.process(&mut DeviceBlock(block));
        }
    }
}

/// Opens a stopped stream whose callback waits for the engine's I/O side.
fn open_stream(config: StreamConfig) -> Result<(Stream, Producer<IoSide>), quanta_audio_io::Error> {
    let (io, incoming) = RingBuffer::new(1);
    let stream = Stream::open(config, DeviceCallback { io: None, incoming })?;
    Ok((stream, io))
}

/// A device channel count, capped at the most that one stream opens.
fn capped(count: u32) -> u16 {
    u16::try_from(count).map_or(MAX_CHANNELS, |count| count.min(MAX_CHANNELS))
}

/// A device block seen as an engine I/O block.
struct DeviceBlock<'a>(AudioBlock<'a>);

impl IoBlock for DeviceBlock<'_> {
    fn input(&self, channel: usize) -> Option<&[f32]> {
        self.0.input(channel)
    }

    fn output(&mut self, channel: usize) -> Option<&mut [f32]> {
        self.0.output(channel)
    }

    fn output_channels(&self) -> usize {
        self.0.output_channels()
    }
}

/// One engine block in planar buffers of up to `N` frames per channel: the
/// I/O buffers of the network clocks (Tunnel and AES67).
pub(crate) struct PlanarBlock<'a, const N: usize> {
    pub(crate) input: &'a [[f32; N]],
    pub(crate) output: &'a mut [[f32; N]],
    pub(crate) frames: usize,
}

impl<const N: usize> IoBlock for PlanarBlock<'_, N> {
    fn input(&self, channel: usize) -> Option<&[f32]> {
        self.input
            .get(channel)
            .map(|samples| &samples[..self.frames])
    }

    fn output(&mut self, channel: usize) -> Option<&mut [f32]> {
        let frames = self.frames;
        self.output
            .get_mut(channel)
            .map(|samples| &mut samples[..frames])
    }

    fn output_channels(&self) -> usize {
        self.output.len()
    }
}

/// The worker hooks of the host: each DSP helper keeps off the plug-in
/// cores and joins the device's audio workgroup, if it has one, for the
/// life of the thread.
#[derive(Clone, Default)]
pub struct Hooks {
    /// The workgroup to join.
    pub workgroup: Option<Arc<Workgroup>>,
    /// The plug-in cores, which DSP threads do not use.
    pub avoid: Arc<[usize]>,
}

/// Keeps the calling DSP thread off the plug-in cores `avoid` (Linux).
pub fn avoid_cores(avoid: &[usize]) {
    #[cfg(target_os = "linux")]
    crate::plugins::avoid_cores(avoid);
    #[cfg(not(target_os = "linux"))]
    let _ = avoid;
}

impl WorkerHooks for Hooks {
    type Guard<'a> = Option<WorkgroupMembership<'a>>;

    fn start(&self, _worker: usize) -> Self::Guard<'_> {
        avoid_cores(&self.avoid);
        // A refused join leaves the thread at its promoted priority.
        self.workgroup
            .as_ref()
            .and_then(|group| group.join_current_thread().ok())
    }
}

impl std::fmt::Debug for DeviceClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceClock")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// The local devices as engine backends, for the capabilities. The
/// backend of the device that `open` runs has its port names.
pub fn backends(devices: &[DeviceInfo], open: Option<&ClockInfo>) -> Vec<Backend> {
    devices
        .iter()
        .map(|device| {
            let ports = open
                .filter(
                    |info| matches!(&info.source, ClockSource::Local(uid) if *uid == device.uid),
                )
                .map(|info| info.ports.clone())
                .unwrap_or_default();
            Backend {
                kind: backend_kind(device.id),
                inputs: capped(device.input_channels),
                outputs: capped(device.output_channels),
                name: device.uid.clone(),
                input_names: ports.inputs,
                output_names: ports.outputs,
            }
        })
        .collect()
}

fn backend_kind(device: DeviceId) -> BackendKind {
    match device {
        DeviceId::Jack => BackendKind::Jack,
        DeviceId::CoreAudio(_) => BackendKind::CoreAudio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workers_stay_below_io_and_use_the_block_period() {
        let mut info = ClockInfo {
            source: ClockSource::Tunnel,
            backend: BackendKind::Tunnel,
            device: "Test".into(),
            rate: SampleRate::Hz96000,
            block: BlockFrames::new(24).unwrap(),
            io: IoChannels {
                inputs: 1,
                outputs: 1,
            },
            input_latency: 0,
            output_latency: 0,
            io_priority: Some(10),
            ports: PortNames::default(),
        };
        let expected = if cfg!(target_os = "macos") {
            DEFAULT_WORKER_LEVEL
        } else {
            9
        };
        assert_eq!(
            info.worker_realtime(),
            Some(RealTime {
                level: expected,
                period: Period {
                    frames: 24,
                    rate: 96000
                }
            })
        );
        for priority in [None, Some(1), Some(0), Some(i32::MIN)] {
            info.io_priority = priority;
            assert_eq!(info.worker_realtime().is_some(), cfg!(target_os = "macos"));
        }
        info.backend = BackendKind::Jack;
        info.io_priority = Some(99);
        assert_eq!(
            info.worker_realtime().unwrap().level,
            if cfg!(target_os = "macos") {
                DEFAULT_WORKER_LEVEL
            } else {
                98
            }
        );
        info.backend = BackendKind::Tunnel;
        info.io_priority = Some(80);
        assert_eq!(
            info.worker_realtime().unwrap().level,
            if cfg!(target_os = "macos") {
                DEFAULT_WORKER_LEVEL
            } else {
                69
            }
        );
    }
}
