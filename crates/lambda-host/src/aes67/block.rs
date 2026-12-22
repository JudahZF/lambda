//! The block thread: the AES67 clock of the engine.
//!
//! The thread runs one block of B frames (1 ms: 48 or 96 at the show
//! rate) at each block boundary of the PTP media clock. The block of media
//! time n runs when it has passed, at media time n + B. Then the thread:
//!
//! 1. takes the datagrams of each received stream from its socket into
//!    its receiver,
//! 2. reads the frames for n to n + B − 1 from each receiver, whose
//!    latency is the receive delay D: the source frames n − D to
//!    n − D + B − 1,
//! 3. runs the engine's [`IoSide`] once,
//! 4. gives the engine outputs to each send's packetiser with media time
//!    n, and sends the packets.
//!
//! The engine's I/O side gives back the outputs of the block before (one
//! block of engine latency). So the source frame with media time t comes
//! out of a send with RTP media time t + D + B, plus the DSP latency of
//! the alignment group of the send's outputs (architecture section 5,
//! "Alignment groups"; the capabilities give each group's latency, and
//! the declared latency, `EngineControl::latency`, is the largest). A send
//! whose outputs are in two groups does not run. A received frame has a
//! margin of D − P
//! after the end of its packet (packet time P), whatever the sender's
//! packet phase. A send's packets leave when their last frame has passed,
//! as from any AES67 sender; 125 µs packets leave in bursts of eight.
//!
//! Without PTP lock (the mapping is not valid) the thread runs the engine
//! on silence every 1 ms of the monotonic clock and sends nothing. At
//! lock, after a step of the timeline, or after it falls more than
//! [`CATCH_UP`] blocks behind, it starts again at the next boundary: it
//! clears the receivers and the partial packets, and ramps the outputs
//! up over [`RAMP_MS`]. Holdover keeps the mapping valid, so audio runs on.
//!
//! The control thread builds every stream and hands it over through a
//! ring ([`BlockLink`]); the thread gives back what it replaces through a
//! second ring, so that the control thread drops it. After setup the
//! thread does not allocate, lock or block, apart from socket calls and
//! its sleep.

use std::io;
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

use lambda_engine::exec::{self, Period, Priority, RealTime};
use lambda_engine::runtime::IoSide;
use lambda_model::{SampleRate, StreamId};
use quanta_aes67::packetiser::Packetiser;
use quanta_aes67::receiver::Receiver;
use quanta_aes67::time::MediaTime;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use tunnel_host::audio::FULL_SCALE;
use tunnel_host::ptp_clock::{ClockMapping, PtpClock};
use tunnel_os::batch::{BATCH, Message, monotonic_nanos, recv_batch, sleep_until_monotonic};
use tunnel_types::Instant;

use super::CHANNELS;
use crate::audio::{PlanarBlock, to_24_bit};

// The receive path scales by `1 / FULL_SCALE`: exact only for a power of 2.
const _: () = assert!(FULL_SCALE.to_bits() == 8_388_608.0_f32.to_bits());

/// The largest block: 1 ms at 96 kHz.
pub(super) const MAX_BLOCK: usize = 96;

/// Room for any datagram of a 1500-byte MTU.
const DATAGRAM: usize = 2048;

/// Commands that may wait for the thread, and values that it may give
/// back before the control thread drops them.
const RING: usize = 512;

/// The most receives, and the most sends: one per AES67 channel.
const MAX_STREAMS: usize = CHANNELS as usize;

/// Blocks behind the media clock after which the thread skips to the
/// current block instead of running each late block.
pub(super) const CATCH_UP: u64 = 20;

/// The output ramp after a start of the timeline.
const RAMP_MS: usize = 10;

/// The longest sleep: the thread looks at its commands and the clock at
/// least this often.
const MAX_SLEEP_NS: u64 = 2_000_000;

/// The block period without lock.
const UNLOCKED_NS: u64 = 1_000_000;

/// The `SCHED_FIFO` level that the thread asks for: the level of the
/// Tunnel network thread, below its PTP thread (81).
const LEVEL: u8 = 80;

/// One block: 1 ms of frames.
pub(super) fn block_frames(rate: SampleRate) -> usize {
    usize::try_from(rate.hz() / 1000).unwrap_or(MAX_BLOCK)
}

/// When to run the next block, from the PTP clock mapping.
#[derive(Debug)]
pub(super) struct Pacer {
    frames: u64,
    rate: tunnel_types::SampleRate,
    /// The media time of the next block, which runs when it has passed;
    /// `None` without lock.
    next: Option<u64>,
    /// The timeline (`ClockMapping::steps`) of `next`.
    steps: u32,
    /// The next block starts a new timeline.
    restart: bool,
    /// Skips to the current block after a stall.
    skips: u64,
}

/// What the block thread does now.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Pace {
    /// No valid PTP time: run on silence, send nothing.
    Unlocked,
    /// Sleep until this host time, then ask again.
    Wait(Instant),
    /// Run the block at media time `time`. After `restart`, clear the
    /// receivers and the partial packets: the timeline is new.
    Run { time: u64, restart: bool },
}

impl Pacer {
    pub(super) fn new(rate: SampleRate) -> Self {
        Self {
            frames: u64::from(rate.hz() / 1000),
            rate: match rate {
                SampleRate::Hz48000 => tunnel_types::SampleRate::Hz48000,
                SampleRate::Hz96000 => tunnel_types::SampleRate::Hz96000,
            },
            next: None,
            steps: 0,
            restart: false,
            skips: 0,
        }
    }

    pub(super) fn pace(&mut self, mapping: &ClockMapping, now: Instant) -> Pace {
        let media = mapping
            .valid
            .then(|| mapping.media(now, self.rate))
            .flatten();
        let Some(media) = media.map(|media| media.0) else {
            self.next = None;
            return Pace::Unlocked;
        };
        let next = match self.next {
            Some(next) if self.steps == mapping.steps => next,
            _ => {
                self.steps = mapping.steps;
                self.restart = true;
                // The block in progress: it runs at its end.
                let next = media / self.frames * self.frames;
                self.next = Some(next);
                next
            }
        };
        let end = next + self.frames;
        if media < end {
            return mapping
                .mono_at(tunnel_types::MediaTime(end), self.rate)
                .map_or(Pace::Unlocked, Pace::Wait);
        }
        let next = if media - end >= CATCH_UP * self.frames {
            // The last block that has passed.
            self.restart = true;
            self.skips += 1;
            (media / self.frames - 1) * self.frames
        } else {
            next
        };
        self.next = Some(next + self.frames);
        Pace::Run {
            time: next,
            restart: std::mem::take(&mut self.restart),
        }
    }
}

/// The counters of one received stream, from its start.
#[derive(Debug, Default)]
pub(super) struct RxCounters {
    pub received: AtomicU64,
    pub lost: AtomicU64,
    pub late: AtomicU64,
}

/// One received stream on the block thread.
pub(super) struct RxStream {
    pub id: StreamId,
    pub rate: SampleRate,
    /// The first AES67 input.
    pub input: usize,
    pub channels: usize,
    pub socket: UdpSocket,
    pub receiver: Receiver,
    pub counters: Arc<RxCounters>,
}

/// One sent stream on the block thread.
pub(super) struct TxStream {
    pub id: StreamId,
    pub rate: SampleRate,
    /// The first AES67 output.
    pub output: usize,
    pub channels: usize,
    /// Connected to the group.
    pub socket: UdpSocket,
    pub packetiser: Packetiser,
    /// One block of frames, `channels` samples each.
    pub frames: Box<[i32]>,
}

/// A change for the block thread.
pub(super) enum Command {
    /// Drive this engine I/O side at this rate. It replaces the one before.
    Attach(IoSide, SampleRate),
    /// Stop driving the engine I/O side.
    Detach,
    Receive(Box<RxStream>),
    Send(Box<TxStream>),
    /// Stop the receive or send with this ID.
    Remove(StreamId),
}

/// What the block thread gives back, for the control thread to drop.
#[expect(
    dead_code,
    reason = "the values are only dropped, on the control thread"
)]
enum Retired {
    Io(IoSide),
    Receive(Box<RxStream>),
    Send(Box<TxStream>),
}

/// Values that the block thread writes and the control thread reads.
#[derive(Debug, Default)]
pub(super) struct BlockShared {
    /// Blocks run on the media clock.
    pub blocks: AtomicU64,
    /// Skips of [`CATCH_UP`] blocks or more: the thread stalled.
    pub late: AtomicU64,
    /// The `SCHED_FIFO` level of the thread; 0 when it runs at normal
    /// priority.
    pub level: AtomicI32,
    /// The control thread sets it while PTP is locked, master or in
    /// holdover. Without it the thread runs on silence and sends nothing:
    /// a clock that still acquires may step.
    pub locked: AtomicBool,
}

/// The control thread's end of the block thread. Dropping it stops and
/// joins the thread.
pub(super) struct BlockLink {
    commands: Producer<Command>,
    retired: Consumer<Retired>,
    shared: Arc<BlockShared>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl BlockLink {
    /// Starts the thread on `clock`, whose host time 0 is `origin` on
    /// `CLOCK_MONOTONIC`, in ns. It asks for real-time priority once, at
    /// its start, and returns when the thread has its priority.
    pub(super) fn start(clock: PtpClock, origin: u64) -> io::Result<Self> {
        let (commands, incoming) = RingBuffer::new(RING);
        let (retire, retired) = RingBuffer::new(RING);
        let shared = Arc::new(BlockShared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let block = BlockThread::new(
            clock,
            origin,
            incoming,
            retire,
            Arc::clone(&shared),
            Arc::clone(&stop),
        );
        let (promoted, ready) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("lambda-aes67".into())
            .spawn(move || block.run(&promoted))?;
        // An error means that the thread has ended; `Drop` joins it.
        let _ = ready.recv();
        Ok(Self {
            commands,
            retired,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    /// Queues `command` for the next pass of the thread. First drops what
    /// the thread gave back.
    ///
    /// # Errors
    ///
    /// The ring is full: `command` comes back.
    pub(super) fn send(&mut self, command: Command) -> Result<(), Command> {
        while let Ok(old) = self.retired.pop() {
            drop(old);
        }
        self.commands.push(command).map_err(|PushError::Full(c)| c)
    }

    pub(super) fn shared(&self) -> &BlockShared {
        &self.shared
    }
}

impl Drop for BlockLink {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        if let Some(thread) = self.thread.take() {
            // A panic on the block thread has already stopped it.
            let _ = thread.join();
        }
    }
}

/// The block thread's state. Everything is allocated before it starts.
struct BlockThread {
    clock: PtpClock,
    origin: u64,
    commands: Consumer<Command>,
    retired: Producer<Retired>,
    shared: Arc<BlockShared>,
    stop: Arc<AtomicBool>,
    io: Option<IoSide>,
    rate: SampleRate,
    pacer: Pacer,
    /// Boxed: the thread moves streams in and out by pointer, and never
    /// frees one.
    #[expect(clippy::vec_box, reason = "no free on the block thread")]
    receives: Vec<Box<RxStream>>,
    #[expect(clippy::vec_box, reason = "no free on the block thread")]
    sends: Vec<Box<TxStream>>,
    /// One block per AES67 input.
    input: Vec<[f32; MAX_BLOCK]>,
    /// One block per AES67 output.
    output: Vec<[f32; MAX_BLOCK]>,
    buffers: Vec<[u8; DATAGRAM]>,
    messages: [Message; BATCH],
    scratch: [i32; MAX_BLOCK],
    /// Frames since the timeline started, up to the end of the ramp.
    ramp: usize,
}

impl BlockThread {
    /// A thread with no engine and no stream, at 48 kHz until an engine
    /// attaches. Allocates every buffer.
    fn new(
        clock: PtpClock,
        origin: u64,
        commands: Consumer<Command>,
        retired: Producer<Retired>,
        shared: Arc<BlockShared>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        let rate = SampleRate::Hz48000;
        Self {
            clock,
            origin,
            commands,
            retired,
            shared,
            stop,
            io: None,
            rate,
            pacer: Pacer::new(rate),
            receives: Vec::with_capacity(MAX_STREAMS),
            sends: Vec::with_capacity(MAX_STREAMS),
            input: vec![[0.0; MAX_BLOCK]; usize::from(CHANNELS)],
            output: vec![[0.0; MAX_BLOCK]; usize::from(CHANNELS)],
            buffers: vec![[0; DATAGRAM]; BATCH],
            messages: [Message::default(); BATCH],
            scratch: [0; MAX_BLOCK],
            ramp: 0,
        }
    }

    fn run(mut self, promoted: &SyncSender<()>) {
        let promotion = exec::promote(Some(RealTime {
            period: Period {
                frames: 48,
                rate: 48_000,
            },
            level: LEVEL,
        }));
        if let Priority::RealTime { level: Some(level) } = promotion.priority {
            self.shared.level.store(i32::from(level), Relaxed);
        }
        let _ = promoted.send(());
        let mut grid = monotonic_nanos();
        while !self.stop.load(Acquire) {
            self.install();
            let now = monotonic_nanos();
            let host = Instant::from_nanos(now.saturating_sub(self.origin));
            let pace = if self.shared.locked.load(Relaxed) {
                self.pacer.pace(&self.clock.mapping(), host)
            } else {
                // At lock the pacer starts a new timeline.
                self.pacer.next = None;
                Pace::Unlocked
            };
            match pace {
                Pace::Run { time, restart } => {
                    if restart {
                        self.restart();
                    }
                    self.block(time);
                    self.shared.late.store(self.pacer.skips, Relaxed);
                    grid = now;
                }
                Pace::Wait(at) => sleep_until_monotonic(
                    self.origin
                        .saturating_add(at.as_nanos())
                        .min(now + MAX_SLEEP_NS),
                ),
                Pace::Unlocked => {
                    self.silence();
                    grid = (grid + UNLOCKED_NS).max(now.saturating_sub(UNLOCKED_NS));
                    sleep_until_monotonic(grid);
                }
            }
        }
    }

    /// Applies the waiting commands while the return ring has room for
    /// what they replace, so the thread never drops a value.
    fn install(&mut self) {
        while !self.retired.is_full() {
            let Ok(command) = self.commands.pop() else {
                return;
            };
            let old = match command {
                Command::Attach(io, rate) => {
                    if rate != self.rate {
                        self.rate = rate;
                        self.pacer = Pacer::new(rate);
                    }
                    self.io.replace(io).map(Retired::Io)
                }
                Command::Detach => self.io.take().map(Retired::Io),
                Command::Receive(stream) if self.receives.len() < MAX_STREAMS => {
                    self.receives.push(stream);
                    None
                }
                Command::Receive(stream) => Some(Retired::Receive(stream)),
                Command::Send(stream) if self.sends.len() < MAX_STREAMS => {
                    self.sends.push(stream);
                    None
                }
                Command::Send(stream) => Some(Retired::Send(stream)),
                Command::Remove(id) => {
                    if let Some(index) = self.receives.iter().position(|s| s.id == id) {
                        Some(Retired::Receive(self.receives.swap_remove(index)))
                    } else {
                        let index = self.sends.iter().position(|s| s.id == id);
                        index.map(|index| Retired::Send(self.sends.swap_remove(index)))
                    }
                }
            };
            if let Some(old) = old {
                let pushed = self.retired.push(old);
                debug_assert!(pushed.is_ok(), "the return ring had room");
            }
        }
    }

    /// A new timeline.
    fn restart(&mut self) {
        for stream in &mut self.receives {
            stream.receiver.reset();
            // Datagrams from before the restart are of the old timeline.
            drain(
                &stream.socket,
                &mut self.buffers,
                &mut self.messages,
                |_| {},
            );
        }
        for stream in &mut self.sends {
            stream.packetiser.reset();
        }
        self.ramp = 0;
    }

    /// One block at media time `time`.
    fn block(&mut self, time: u64) {
        let frames = block_frames(self.rate);
        // The inputs that a receive writes in whole; the others are silent.
        let mut written = [false; CHANNELS as usize];
        for stream in &mut self.receives {
            let current = stream.rate == self.rate;
            let receiver = &mut stream.receiver;
            drain(
                &stream.socket,
                &mut self.buffers,
                &mut self.messages,
                |datagram| {
                    if current {
                        receiver.receive(datagram, MediaTime(time));
                    }
                },
            );
            if current && stream.present(time, frames, &mut self.input) {
                written[stream.input..stream.input + stream.channels].fill(true);
            }
        }
        for (samples, _) in (self.input.iter_mut().zip(written)).filter(|(_, written)| !written) {
            samples[..frames].fill(0.0);
        }
        self.process(frames);
        let ramp = block_frames(self.rate) * RAMP_MS;
        if self.ramp < ramp {
            for samples in &mut self.output {
                for (k, sample) in samples[..frames].iter_mut().enumerate() {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "a ramp of a few hundred frames"
                    )]
                    let gain = ((self.ramp + k) as f32 / ramp as f32).min(1.0);
                    *sample *= gain;
                }
            }
            self.ramp += frames;
        }
        for stream in &mut self.sends {
            if stream.rate == self.rate {
                stream.send(time, frames, &self.output, &mut self.scratch);
            }
        }
        self.shared.blocks.fetch_add(1, Relaxed);
    }

    /// One block without lock: the engine runs on silence; datagrams are
    /// dropped and nothing is sent.
    fn silence(&mut self) {
        let frames = block_frames(self.rate);
        for samples in &mut self.input {
            samples[..frames].fill(0.0);
        }
        for stream in &self.receives {
            drain(
                &stream.socket,
                &mut self.buffers,
                &mut self.messages,
                |_| {},
            );
        }
        self.process(frames);
        self.ramp = 0;
    }

    /// Runs the engine, if one of this block size is attached. Else the
    /// outputs are silence.
    fn process(&mut self, frames: usize) {
        match self.io.as_mut().filter(|io| io.frames() == frames) {
            Some(io) => {
                io.process(&mut PlanarBlock {
                    input: &self.input,
                    output: &mut self.output,
                    frames,
                });
            }
            None => {
                for samples in &mut self.output {
                    samples[..frames].fill(0.0);
                }
            }
        }
    }
}

impl RxStream {
    /// Writes the frames for media times `time` to `time + frames − 1`
    /// into its inputs, silence for a frame that it does not have, and
    /// publishes the counters. Returns true if it wrote its inputs: false
    /// if they are not AES67 inputs.
    fn present(&mut self, time: u64, frames: usize, input: &mut [[f32; MAX_BLOCK]]) -> bool {
        let Some(channels) = input.get_mut(self.input..self.input + self.channels) else {
            return false;
        };
        for (k, time) in (time..).take(frames).enumerate() {
            let frame = self.receiver.present(MediaTime(time)).unwrap_or_default();
            for (channel, &sample) in channels.iter_mut().zip(frame) {
                // Exact: a 24-bit value fits in the f32 mantissa.
                #[expect(clippy::cast_precision_loss, reason = "24-bit values are exact in f32")]
                let value = sample as f32;
                // FULL_SCALE is 2^23 (asserted above): the product is the
                // exact quotient.
                channel[k] = value * (1.0 / FULL_SCALE);
            }
            for channel in channels.iter_mut().skip(frame.len()) {
                channel[k] = 0.0;
            }
        }
        let counters = self.receiver.counters();
        self.counters.received.store(counters.received, Relaxed);
        self.counters.lost.store(counters.lost, Relaxed);
        self.counters.late.store(counters.late, Relaxed);
        true
    }
}

impl TxStream {
    /// Packetises one block of its outputs from media time `time` and
    /// sends the packets that it completes.
    fn send(
        &mut self,
        time: u64,
        frames: usize,
        output: &[[f32; MAX_BLOCK]],
        scratch: &mut [i32; MAX_BLOCK],
    ) {
        let Some(channels) = output.get(self.output..self.output + self.channels) else {
            return;
        };
        for (channel, samples) in channels.iter().enumerate() {
            to_24_bit(&samples[..frames], &mut scratch[..frames]);
            for (frame, &sample) in self
                .frames
                .chunks_exact_mut(self.channels)
                .zip(&scratch[..frames])
            {
                frame[channel] = sample;
            }
        }
        let socket = &self.socket;
        self.packetiser.push(
            MediaTime(time),
            &self.frames[..frames * self.channels],
            |packet| {
                // A lost send is a lost packet for the receivers; the
                // next block sends again.
                let _ = socket.send(packet);
            },
        );
    }
}

/// Takes every datagram that waits on `socket`, in batches, and gives
/// each whole one to `take`.
fn drain(
    socket: &UdpSocket,
    buffers: &mut [[u8; DATAGRAM]],
    messages: &mut [Message; BATCH],
    mut take: impl FnMut(&[u8]),
) {
    loop {
        let slices = buffers.iter_mut().map(<[u8; DATAGRAM]>::as_mut_slice);
        let Ok(taken) = recv_batch(socket, slices, messages) else {
            return;
        };
        for (buffer, message) in buffers.iter().zip(&messages[..taken]) {
            if !message.truncated {
                take(&buffer[..message.len]);
            }
        }
        if taken < BATCH {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::num::NonZeroU16;
    use std::time::Duration;

    use assert_no_alloc::assert_no_alloc;
    use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
    use lambda_engine::{DEFAULT_HISTORY, Engine, EngineConfig};
    use lambda_model::{ClockSource, PtpDomain, Show, ShowId};
    use lambda_protocol::EngineId;
    use quanta_aes67::pcm::Encoding;
    use quanta_aes67::rtp::{HEADER_LEN, RtpHeader};
    use quanta_aes67::sdp::{Origin, StreamDescription};
    use quanta_aes67::time::{PacketTime, SampleRate as Aes67Rate, rtp_timestamp};

    use super::*;
    use crate::audio::aes67_format;

    fn engine() -> Engine {
        let (block, io) = aes67_format(SampleRate::Hz48000);
        let plan = lambda_engine::plan::PlanConfig {
            rate: SampleRate::Hz48000,
            block,
            io,
        };
        let clock = ClockSource::Aes67 {
            domain: PtpDomain::default(),
        };
        let show = Show::new(ShowId::generate(), "block", plan.rate, clock);
        lambda_engine::start(
            EngineConfig {
                engine: EngineId(show.id.0),
                plan,
                fx: lambda_engine::FxKinds::default(),
                aes67: true,
                policy: Policy {
                    pool: NonZeroU16::MIN,
                    workers: WorkerChoice::All,
                    budget: BudgetPercent::DEFAULT,
                },
                realtime: None,
                costs: CostModel::free(plan.rate, plan.block),
                backends: Vec::new(),
                store: None,
                history: DEFAULT_HISTORY,
                racks: None,
            },
            show,
            (),
        )
        .unwrap()
    }

    fn local_socket() -> UdpSocket {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket.set_nonblocking(true).unwrap();
        socket
    }

    /// Architecture section 4: after setup the block thread does not
    /// allocate or free. It takes an engine and streams from the control
    /// thread, receives, runs the engine, sends, and gives a removed
    /// stream back, all inside an allocation-checked scope.
    #[test]
    fn the_block_thread_does_not_allocate() {
        let (mut commands, incoming) = RingBuffer::new(RING);
        let (retire, mut retired) = RingBuffer::new(RING);
        let rate = SampleRate::Hz48000;
        let mut thread = BlockThread::new(
            tunnel_host::ptp_clock::PtpClockWriter::new().reader(),
            0,
            incoming,
            retire,
            Arc::default(),
            Arc::default(),
        );
        let description = StreamDescription {
            origin: Origin {
                username: "-".into(),
                session_id: 1,
                version: 1,
                address: Ipv4Addr::LOCALHOST,
            },
            name: "in".into(),
            destination: SocketAddrV4::new(Ipv4Addr::new(239, 69, 0, 1), 5004),
            ttl: 1,
            payload_type: 97,
            encoding: Encoding::L24,
            rate: 48_000,
            channels: NonZeroU16::new(2).unwrap(),
            packet_time: PacketTime::Ms1,
            reference: None,
            media_clock_offset: 0,
        };
        let rx_socket = local_socket();
        let rx_address = rx_socket.local_addr().unwrap();
        let counters = Arc::new(RxCounters::default());
        let receive = RxStream {
            id: StreamId::generate(),
            rate,
            input: 0,
            channels: 2,
            socket: rx_socket,
            receiver: Receiver::new(&description, 96, MAX_BLOCK),
            counters: Arc::clone(&counters),
        };
        let receive_id = receive.id;
        let sink = local_socket();
        let tx_socket = local_socket();
        tx_socket.connect(sink.local_addr().unwrap()).unwrap();
        let mut packetiser =
            Packetiser::new(NonZeroU16::new(2).unwrap(), PacketTime::Ms1, 98, 1, 0);
        packetiser.start(Aes67Rate::Hz48000).unwrap();
        let send = TxStream {
            id: StreamId::generate(),
            rate,
            output: 0,
            channels: 2,
            socket: tx_socket,
            packetiser,
            frames: vec![0; 2 * MAX_BLOCK].into_boxed_slice(),
        };
        let engine = engine();
        let commands_in = [
            Command::Attach(engine.io, rate),
            Command::Receive(Box::new(receive)),
            Command::Send(Box::new(send)),
        ];
        for command in commands_in {
            assert!(commands.push(command).is_ok());
        }
        // One packet for block 960 (presented D = 96 frames later).
        let mut packet = vec![0; HEADER_LEN];
        let header = RtpHeader {
            marker: false,
            payload_type: 97,
            sequence: 0,
            timestamp: rtp_timestamp(MediaTime(960), 0),
            ssrc: 7,
        };
        header.write((&mut packet[..HEADER_LEN]).try_into().unwrap());
        packet.extend_from_slice(&[0x10; 3 * 2 * 48]);
        assert_no_alloc(|| {
            thread.install();
            thread.restart();
        });
        let sender = local_socket();
        sender.send_to(&packet, rx_address).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert_no_alloc(|| {
            for block in 0..4 {
                thread.block(1_056 + 48 * block);
            }
        });
        assert!(commands.push(Command::Remove(receive_id)).is_ok());
        assert_no_alloc(|| thread.install());
        assert_eq!((thread.receives.len(), thread.sends.len()), (0, 1));
        assert!(matches!(retired.pop(), Ok(Retired::Receive(_))));
        assert_eq!(thread.shared.blocks.load(Relaxed), 4);
        assert_eq!(counters.received.load(Relaxed), 1);
        let mut buffer = [0; 2048];
        assert!(sink.recv(&mut buffer).is_ok(), "the send sent a packet");
    }

    /// A valid mapping whose PTP time is `ptp_ns` at host time 0, with no
    /// rate correction.
    fn mapping(ptp_ns: u64, steps: u32) -> ClockMapping {
        ClockMapping {
            mono: Instant::ZERO,
            ptp_nanos: ptp_ns,
            rate_ppt: 0,
            valid: true,
            steps,
        }
    }

    fn at_us(us: u64) -> Instant {
        Instant::from_nanos(us * 1_000)
    }

    /// The pacer runs each 1 ms block of media time once, when it has
    /// passed. It starts a new timeline at lock and at a step, runs a short
    /// backlog block by block, and skips a long one.
    #[test]
    fn blocks_follow_the_media_clock() {
        let mut pacer = Pacer::new(SampleRate::Hz48000);
        let mut unlocked = mapping(0, 0);
        unlocked.valid = false;
        assert_eq!(pacer.pace(&unlocked, at_us(0)), Pace::Unlocked);

        // PTP time 10.0004 s at host time 0: media time 480 019.2.
        let clock = mapping(10_000_400_000, 1);
        let Pace::Wait(wake) = pacer.pace(&clock, at_us(0)) else {
            panic!("the first block waits for its boundary");
        };
        assert_eq!(wake, at_us(600), "block 480 000 ends at 10.001 s");
        assert_eq!(
            pacer.pace(&clock, wake),
            Pace::Run {
                time: 480_000,
                restart: true
            }
        );
        assert!(matches!(pacer.pace(&clock, wake), Pace::Wait(_)));
        // 2.5 ms late: the next two blocks run at once, in order.
        let late = at_us(600 + 2_500);
        for time in [480_048, 480_096] {
            assert_eq!(
                pacer.pace(&clock, late),
                Pace::Run {
                    time,
                    restart: false
                }
            );
        }
        assert!(matches!(pacer.pace(&clock, late), Pace::Wait(_)));
        // A stall of CATCH_UP blocks: skip to the current block.
        let stalled = at_us(600 + 1_000 * (3 + CATCH_UP));
        assert_eq!(
            pacer.pace(&clock, stalled),
            Pace::Run {
                time: 480_000 + 48 * (3 + CATCH_UP),
                restart: true
            }
        );
        // A step of the timeline starts again at the next boundary.
        let stepped = mapping(10_000_400_000, 2);
        assert!(matches!(pacer.pace(&stepped, stalled), Pace::Wait(_)));
        let Pace::Run { restart, .. } = pacer.pace(&stepped, at_us(100_000)) else {
            panic!("the block after the step runs");
        };
        assert!(restart);
    }
}
