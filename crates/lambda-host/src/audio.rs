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
    Aggregate, AggregateMember, AudioBlock, Callback, Counters, DeviceId, DeviceInfo,
    FailureReason, MAX_CHANNELS, PortNames, Stream, StreamConfig, StreamState, Workgroup,
    WorkgroupMembership,
};
use rtrb::{Consumer, Producer, RingBuffer};
use tunnel_host::audio::FULL_SCALE;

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
    /// The channel names of the engine, in channel order: the JACK port
    /// names, or on Core Audio with extra devices `"<device name> <n>"`.
    /// Else empty.
    pub ports: PortNames,
    /// Why connected extra devices are silent in this session: Core Audio
    /// did not join them to the clock device. `None` for other clocks.
    pub devices: Option<String>,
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

/// An extra local device of the host settings, with its channel counts
/// when the operator added it. The counts fix its place in the layout
/// ([`channel_map`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredDevice {
    /// The stable device UID.
    pub uid: String,
    /// The display name.
    pub name: String,
    /// The input channels in the layout.
    pub inputs: u16,
    /// The output channels in the layout.
    pub outputs: u16,
}

/// The stream channel of each engine channel, per direction. `None`: an
/// input that is silent, or an output that goes nowhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelMap {
    /// The stream input of each engine input.
    pub inputs: Box<[Option<u16>]>,
    /// The stream output of each engine output.
    pub outputs: Box<[Option<u16>]>,
}

/// The channel layout of a local clock. The engine channels are the
/// channels of each device of `layout` in order (the clock device first),
/// with the counts that `layout` gives, up to [`MAX_CHANNELS`] in each
/// direction. `stream` is the devices of the open stream in its channel
/// order, with the channels that each one gives.
///
/// The layout does not move when the stream differs, because a patch is an
/// index into it: a device that is not in the stream keeps its channels,
/// silent; a device with fewer channels than its count is silent on the
/// rest; a device with more does not use the surplus.
pub fn channel_map(layout: &[StoredDevice], stream: &[AggregateMember]) -> ChannelMap {
    let direction = |count: fn(&StoredDevice) -> u16, gives: fn(&AggregateMember) -> u32| {
        layout
            .iter()
            .flat_map(|device| {
                let mut first = 0;
                let found = stream.iter().find_map(|member| {
                    let at = first;
                    first += gives(member);
                    (member.uid == device.uid).then_some((at, gives(member)))
                });
                (0..count(device)).map(move |channel| {
                    let (at, given) = found?;
                    let channel = u32::from(channel);
                    (channel < given)
                        .then(|| u16::try_from(at + channel).ok())
                        .flatten()
                })
            })
            .take(usize::from(MAX_CHANNELS))
            .collect()
    };
    ChannelMap {
        inputs: direction(|device| device.inputs, |member| member.input_channels),
        outputs: direction(|device| device.outputs, |member| member.output_channels),
    }
}

/// The device that a local clock's stream runs on, with its members in
/// channel order: an aggregate of the clock `device` and the `connected`
/// extra devices, or with none connected the clock device alone. If Core
/// Audio does not make the aggregate or leaves a device out, the third
/// value says why the extras are silent.
fn join(
    device: &DeviceInfo,
    connected: &[&DeviceInfo],
) -> (Option<Aggregate>, Vec<AggregateMember>, Option<String>) {
    let alone = || {
        vec![AggregateMember {
            uid: device.uid.clone(),
            input_channels: device.input_channels,
            output_channels: device.output_channels,
        }]
    };
    if connected.is_empty() {
        return (None, alone(), None);
    }
    let others: Vec<DeviceId> = connected.iter().map(|device| device.id).collect();
    match Aggregate::create(device.id, &others) {
        Ok(aggregate) => {
            let members = aggregate.members().to_vec();
            let left: Vec<&str> = connected
                .iter()
                .filter(|extra| !members.iter().any(|member| member.uid == extra.uid))
                .map(|extra| extra.name.as_str())
                .collect();
            let note = (!left.is_empty()).then(|| {
                format!(
                    "Core Audio did not take {}: its channels are silent",
                    left.join(", ")
                )
            });
            (Some(aggregate), members, note)
        }
        Err(error) => (
            None,
            alone(),
            Some(format!(
                "Core Audio did not join the extra devices to the clock device ({error}); their channels are silent"
            )),
        ),
    }
}

/// One name per engine channel of `layout`: `"<device name> <n>"`, with n
/// from 1 for each device.
fn layout_names(layout: &[StoredDevice]) -> PortNames {
    let names = |count: fn(&StoredDevice) -> u16| -> Vec<String> {
        layout
            .iter()
            .flat_map(|device| (1..=count(device)).map(|n| format!("{} {n}", device.name)))
            .take(usize::from(MAX_CHANNELS))
            .collect()
    };
    PortNames {
        inputs: names(|device| device.inputs),
        outputs: names(|device| device.outputs),
    }
}

/// A local device stream as the engine's clock. The stream drops before
/// the aggregate device that it runs on (field order).
pub struct DeviceClock {
    stream: Stream,
    counters: Counters,
    io: Producer<IoSide>,
    workgroup: Option<Arc<Workgroup>>,
    info: ClockInfo,
    /// Kept for the life of the stream on it.
    _aggregate: Option<Aggregate>,
}

impl DeviceClock {
    /// Opens the device whose stable name (UID, or JACK server name) is
    /// `name`, with all its channels up to [`MAX_CHANNELS`], connected to
    /// its physical ports, and asks for `block` frames per buffer (JACK
    /// keeps its own). It asks for `rate`; if the device runs at
    /// another rate that Lambda supports (JACK owns its rate), it opens at
    /// that rate. The stream stays stopped until [`Clock::start`].
    ///
    /// On Core Audio, the `extras` follow the clock device in the layout
    /// ([`channel_map`]); an extra that is the clock device is ignored.
    /// With an extra device that is connected, the stream runs on an
    /// aggregate device of the clock device and the connected extras. If
    /// Core Audio does not make it, the clock device runs alone, the
    /// extras are silent and [`ClockInfo::devices`] says why. JACK ignores
    /// `extras`.
    ///
    /// DSP threads share an owned workgroup for their whole life.
    ///
    /// # Errors
    ///
    /// The device is missing, has an unsupported format, or did not open.
    pub fn open(
        name: &str,
        rate: SampleRate,
        block: BlockFrames,
        extras: &[StoredDevice],
    ) -> Result<Self, ClockError> {
        let devices = quanta_audio_io::enumerate_devices()?;
        let device = devices
            .iter()
            .find(|device| device.uid == name)
            .ok_or_else(|| ClockError::DeviceMissing(name.to_owned()))?;
        let core_audio = matches!(device.id, DeviceId::CoreAudio(_));
        let clock = StoredDevice {
            uid: device.uid.clone(),
            name: device.name.clone(),
            inputs: capped(device.input_channels),
            outputs: capped(device.output_channels),
        };
        let layout: Vec<StoredDevice> = std::iter::once(clock)
            .chain(
                extras
                    .iter()
                    .filter(|extra| core_audio && extra.uid != device.uid)
                    .cloned(),
            )
            .collect();
        let connected: Vec<&DeviceInfo> = layout[1..]
            .iter()
            .filter_map(|extra| devices.iter().find(|device| device.uid == extra.uid))
            .collect();
        let (aggregate, members, note) = join(device, &connected);
        let target = aggregate.as_ref().map_or(device, Aggregate::info);
        let config = StreamConfig {
            device: Some(target.id),
            sample_rate: rate.hz(),
            frames_per_buffer: u32::from(block.get()),
            input_channels: capped(target.input_channels),
            output_channels: capped(target.output_channels),
            auto_connect: true,
        };
        if config.input_channels == 0 && config.output_channels == 0 {
            return Err(ClockError::NoChannels(name.to_owned()));
        }
        let map = channel_map(&layout, &members);
        let (stream, io) = match open_stream(config, map.clone()) {
            Err(quanta_audio_io::Error::SampleRateMismatch { actual, .. }) => {
                SampleRate::try_from(actual).map_err(|_| ClockError::UnsupportedRate(actual))?;
                open_stream(
                    StreamConfig {
                        sample_rate: actual,
                        ..config
                    },
                    map.clone(),
                )?
            }
            opened => opened?,
        };
        let actual = stream.info();
        let rate = SampleRate::try_from(actual.sample_rate)
            .map_err(|_| ClockError::UnsupportedRate(actual.sample_rate))?;
        let block = u16::try_from(actual.frames_per_buffer)
            .ok()
            .and_then(BlockFrames::new)
            .ok_or(ClockError::UnsupportedBlock(actual.frames_per_buffer))?;
        let ports = if layout.len() > 1 {
            layout_names(&layout)
        } else {
            stream.port_names().clone()
        };
        let info = ClockInfo {
            source: ClockSource::Local(device.uid.clone()),
            backend: backend_kind(device.id),
            device: device.name.clone(),
            rate,
            block,
            io: IoChannels {
                inputs: channel_count(map.inputs.len()),
                outputs: channel_count(map.outputs.len()),
            },
            input_latency: actual.input_latency.maximum_frames,
            output_latency: actual.output_latency.maximum_frames,
            io_priority: stream.real_time_priority(),
            ports,
            devices: note,
        };
        // A missing workgroup only costs scheduling quality, not audio.
        let workgroup = stream.workgroup().ok().flatten().map(Arc::new);
        Ok(Self {
            counters: stream.counters(),
            stream,
            io,
            workgroup,
            info,
            _aggregate: aggregate,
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
    map: ChannelMap,
}

impl Callback for DeviceCallback {
    fn process(&mut self, block: AudioBlock<'_>) {
        if self.io.is_none() {
            self.io = self.incoming.pop().ok();
        }
        if let Some(io) = &mut self.io {
            io.process(&mut DeviceBlock {
                block,
                map: &self.map,
            });
        }
    }
}

/// Opens a stopped stream whose callback waits for the engine's I/O side
/// and gives it the stream channels through `map`.
fn open_stream(
    config: StreamConfig,
    map: ChannelMap,
) -> Result<(Stream, Producer<IoSide>), quanta_audio_io::Error> {
    let (io, incoming) = RingBuffer::new(1);
    let callback = DeviceCallback {
        io: None,
        incoming,
        map,
    };
    let stream = Stream::open(config, callback)?;
    Ok((stream, io))
}

/// A device channel count, capped at the most that one stream opens.
pub(crate) fn capped(count: u32) -> u16 {
    u16::try_from(count).map_or(MAX_CHANNELS, |count| count.min(MAX_CHANNELS))
}

/// A channel count of the layout, which [`channel_map`] keeps at most
/// [`MAX_CHANNELS`].
fn channel_count(count: usize) -> u16 {
    u16::try_from(count).unwrap_or(MAX_CHANNELS)
}

/// A device block seen as an engine I/O block, through the channel map.
/// Stream outputs that the map does not use stay silent.
struct DeviceBlock<'a, 'm> {
    block: AudioBlock<'a>,
    map: &'m ChannelMap,
}

impl IoBlock for DeviceBlock<'_, '_> {
    fn input(&self, channel: usize) -> Option<&[f32]> {
        let stream = (*self.map.inputs.get(channel)?)?;
        self.block.input(usize::from(stream))
    }

    fn output(&mut self, channel: usize) -> Option<&mut [f32]> {
        let stream = (*self.map.outputs.get(channel)?)?;
        self.block.output(usize::from(stream))
    }

    fn output_channels(&self) -> usize {
        self.map.outputs.len()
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

/// Converts samples to 24 bits: rounds, a half away from zero, and clips to
/// the 24-bit range; NaN gives 0. It gives the bits of
/// [`tunnel_host::audio::from_f32`], but the compiler vectorises it on every
/// CPU: `f32::round` is a library call for each sample without SSE4.1, and
/// so is a cast to `i32` one at a time.
pub(crate) fn to_24_bit(samples: &[f32], out: &mut [i32]) {
    for (sample, out) in samples.iter().zip(out) {
        let sample = if sample.is_nan() { 0.0 } else { *sample };
        let scaled = (sample * FULL_SCALE).clamp(-FULL_SCALE, FULL_SCALE - 1.0);
        let size = scaled.abs();
        // Between 2^23 and 2^24 the f32 values are the integers. So this sum
        // rounds `size` to an integer, a half to even, and its bits count
        // the integers from 2^23.
        let sum = size + FULL_SCALE;
        let half_down = size - (sum - FULL_SCALE) >= 0.5;
        let whole = (sum.to_bits() - FULL_SCALE.to_bits()).cast_signed() + i32::from(half_down);
        *out = if scaled < 0.0 { -whole } else { whole };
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
/// backend of the device that `open` runs has the channels of the engine
/// (its layout, with the extra devices) and their names.
pub fn backends(devices: &[DeviceInfo], open: Option<&ClockInfo>) -> Vec<Backend> {
    devices
        .iter()
        .map(|device| {
            let open = open.filter(
                |info| matches!(&info.source, ClockSource::Local(uid) if *uid == device.uid),
            );
            let ports = open.map(|info| info.ports.clone()).unwrap_or_default();
            Backend {
                kind: backend_kind(device.id),
                inputs: open.map_or(capped(device.input_channels), |info| info.io.inputs),
                outputs: open.map_or(capped(device.output_channels), |info| info.io.outputs),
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

    fn stored(uid: &str, inputs: u16, outputs: u16) -> StoredDevice {
        StoredDevice {
            uid: uid.into(),
            name: uid.into(),
            inputs,
            outputs,
        }
    }

    fn member(uid: &str, inputs: u32, outputs: u32) -> AggregateMember {
        AggregateMember {
            uid: uid.into(),
            input_channels: inputs,
            output_channels: outputs,
        }
    }

    /// A patch is an index into the layout, so the layout keeps the stored
    /// counts of each extra device whatever the stream has: a missing
    /// device or channel is silent, a surplus channel is not used.
    #[test]
    fn the_channel_layout_keeps_stored_counts() {
        let layout = [
            stored("clock", 2, 2),
            stored("mic", 1, 0),
            stored("loop", 2, 2),
        ];
        let map = |stream: &[AggregateMember]| {
            let map = channel_map(&layout, stream);
            (map.inputs.to_vec(), map.outputs.to_vec())
        };
        let all = [
            member("clock", 2, 2),
            member("mic", 1, 0),
            member("loop", 2, 2),
        ];
        assert_eq!(
            map(&all),
            (
                vec![Some(0), Some(1), Some(2), Some(3), Some(4)],
                vec![Some(0), Some(1), Some(2), Some(3)]
            )
        );
        // The microphone is gone: its input is silent, the loopback stays
        // at engine inputs 4 and 5 and takes stream inputs 3 and 4.
        assert_eq!(
            map(&[member("clock", 2, 2), member("loop", 2, 2)]),
            (
                vec![Some(0), Some(1), None, Some(2), Some(3)],
                vec![Some(0), Some(1), Some(2), Some(3)]
            )
        );
        // The loopback now has 1 channel each way, then 4 each way.
        assert_eq!(
            map(&[
                member("clock", 2, 2),
                member("mic", 1, 0),
                member("loop", 1, 1)
            ]),
            (
                vec![Some(0), Some(1), Some(2), Some(3), None],
                vec![Some(0), Some(1), Some(2), None]
            )
        );
        assert_eq!(
            map(&[
                member("clock", 2, 2),
                member("loop", 4, 4),
                member("mic", 1, 0)
            ]),
            (
                vec![Some(0), Some(1), Some(6), Some(2), Some(3)],
                vec![Some(0), Some(1), Some(2), Some(3)]
            )
        );
        // No extra device: the stream channels as they are.
        let alone = channel_map(&layout[..1], &all[..1]);
        assert_eq!(
            (alone.inputs.to_vec(), alone.outputs.to_vec()),
            (vec![Some(0), Some(1)], vec![Some(0), Some(1)])
        );
    }

    /// A Tunnel or AES67 output and a recording keep the bits of Tunnel's
    /// own conversion: over all exponents and signs, at each half step, at
    /// the clip points and for NaN.
    #[test]
    fn to_24_bit_gives_the_bits_of_the_tunnel_conversion() {
        let halves = (0..=u16::MAX).flat_map(|k| {
            let step = (f32::from(k) + 0.5) / FULL_SCALE;
            [step, -step, 1.0 - step, step - 1.0]
        });
        let samples: Vec<f32> = (0..=u32::MAX)
            .step_by(65_521)
            .map(f32::from_bits)
            .chain(halves)
            .chain([1.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY])
            .collect();
        let mut expected = vec![0; samples.len()];
        let mut converted = vec![0; samples.len()];
        tunnel_host::audio::from_f32(&samples, &mut expected);
        to_24_bit(&samples, &mut converted);
        assert_eq!(converted, expected);
    }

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
            devices: None,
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
