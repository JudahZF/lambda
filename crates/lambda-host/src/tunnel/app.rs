//! The audio app: drives the engine's I/O side from the Tunnel network
//! thread.

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

use lambda_dsp::SampleRate;
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::runtime::IoSide;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use tunnel_device::Adoption;
use tunnel_host::audio::{AudioApp, Block, MAX_FRAMES, to_f32};

use super::protect::CycleWithhold;
use super::{CHANNELS, INPUTS, OUTPUTS};
use crate::audio::{PlanarBlock, to_24_bit};

/// [`Shared::origin`] while no engine has taken a cycle.
const UNMAPPED: u64 = u64::MAX;

/// I/O sides that may wait for the network thread.
const ATTACH_RING: usize = 2;

/// I/O sides that the network thread may give back before the control
/// thread drops them.
const RETURN_RING: usize = 2;

/// Counters that the network thread writes and the control thread reads.
#[derive(Debug, Default)]
pub(super) struct Shared {
    cycles: AtomicU64,
    skipped: AtomicU64,
    withheld: AtomicU64,
    /// The frames of the last cycle; 0 before the first.
    frames: AtomicUsize,
    /// The presentation time of engine input frame 0 of the attached
    /// engine, from the last cycle that it took; [`UNMAPPED`] before one.
    origin: AtomicU64,
    #[cfg(target_os = "linux")]
    thread: std::sync::atomic::AtomicI32,
}

impl Shared {
    pub(super) fn counters(&self) -> AudioCounters {
        AudioCounters {
            cycles: self.cycles.load(Relaxed),
            skipped: self.skipped.load(Relaxed),
            withheld: self.withheld.load(Relaxed),
            block: u16::try_from(self.frames.load(Relaxed))
                .ok()
                .and_then(BlockFrames::new),
        }
    }
}

/// A read of the audio app's counters. Counts are from device start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioCounters {
    /// Tunnel cycles that the app ran.
    pub cycles: u64,
    /// Cycles that played silence because no engine was attached or the
    /// engine's block size was not the cycle size.
    pub skipped: u64,
    /// Cycles marked as not rendered for the protected flows (Tunnel
    /// AB-25), the skipped ones included.
    pub withheld: u64,
    /// The size of the last cycle, or `None` before the first.
    pub block: Option<BlockFrames>,
}

/// The [`AudioApp`] of the Lambda device. Sink endpoint [`INPUTS`] feeds
/// the engine inputs; the engine outputs feed source endpoint [`OUTPUTS`].
///
/// It marks each cycle that did not carry a rendered engine block as not
/// rendered (Tunnel AB-25): no engine, another block size, a missed block
/// (the lead was late or a DSP task failed), a stopped engine (a DSP fault,
/// `DspHalted`), and every cycle while the role does not let the engine send
/// (the `send` flag of [`EngineApp::new`]), for example a show that is not
/// admitted. The device then sends no packet of a protected flow for that
/// cycle, so receivers do not play valid silence. A mark has no effect on
/// other flows.
pub struct EngineApp {
    io: Option<IoSide>,
    withhold: Box<dyn CycleWithhold>,
    send: Arc<AtomicBool>,
    attach: Consumer<IoSide>,
    retired: Producer<IoSide>,
    /// One block per engine input, [`MAX_FRAMES`] frames each.
    input: Vec<[f32; MAX_FRAMES]>,
    /// One block per engine output.
    output: Vec<[f32; MAX_FRAMES]>,
    shared: Arc<Shared>,
}

/// The control thread's end of an [`EngineApp`].
pub struct AppLink {
    send: Arc<AtomicBool>,
    attach: Producer<IoSide>,
    retired: Consumer<IoSide>,
    shared: Arc<Shared>,
}

impl EngineApp {
    /// A new app with no engine and its link. Allocates every buffer. The
    /// redundancy role sets `send` while the engine may send its protected
    /// flows; the app reads it at every cycle.
    pub fn new(withhold: Box<dyn CycleWithhold>, send: Arc<AtomicBool>) -> (Self, AppLink) {
        let (attach_tx, attach_rx) = RingBuffer::new(ATTACH_RING);
        let (retired_tx, retired_rx) = RingBuffer::new(RETURN_RING);
        let shared = Arc::new(Shared {
            origin: AtomicU64::new(UNMAPPED),
            ..Shared::default()
        });
        let channels = usize::from(CHANNELS);
        let app = Self {
            io: None,
            withhold,
            send: Arc::clone(&send),
            attach: attach_rx,
            retired: retired_tx,
            input: vec![[0.0; MAX_FRAMES]; channels],
            output: vec![[0.0; MAX_FRAMES]; channels],
            shared: Arc::clone(&shared),
        };
        let link = AppLink {
            send,
            attach: attach_tx,
            retired: retired_rx,
            shared,
        };
        (app, link)
    }

    /// Installs every waiting I/O side, in order, while the return ring has
    /// room for the one that it replaces. So no I/O side is dropped here.
    fn install(&mut self) {
        while !self.retired.is_full() {
            let Ok(io) = self.attach.pop() else {
                return;
            };
            if let Some(old) = self.io.replace(io) {
                let pushed = self.retired.push(old);
                debug_assert!(pushed.is_ok(), "the return ring had room");
            }
        }
    }
}

impl AudioApp for EngineApp {
    /// Runs one engine block per Tunnel cycle: converts the sink channels
    /// to `f32`, runs [`IoSide::process`], converts the engine outputs to
    /// the source channels. Plays silence when no engine is attached or
    /// its block is not the cycle size. Marks every cycle that does not
    /// carry a rendered block, or that the role does not let it send, as
    /// not rendered.
    ///
    /// Real-time: no allocation, no free, no lock, no wait.
    fn process(&mut self, block: &mut Block<'_>) {
        #[cfg(target_os = "linux")]
        if self.shared.thread.load(Relaxed) == 0 {
            // gettid is a nonblocking syscall. Publish once; file I/O stays on control.
            self.shared
                .thread
                .store(rustix::thread::gettid().as_raw_nonzero().get(), Relaxed);
        }
        self.install();
        let frames = block.frames();
        let shared = &*self.shared;
        shared.cycles.fetch_add(1, Relaxed);
        shared.frames.store(frames, Relaxed);
        let Some(io) = self.io.as_mut().filter(|io| io.frames() == frames) else {
            shared.skipped.fetch_add(1, Relaxed);
            shared.withheld.fetch_add(1, Relaxed);
            self.withhold.withhold(block);
            return;
        };
        for (channel, samples) in (0..).zip(&mut self.input) {
            let samples = &mut samples[..frames];
            match block.sink(INPUTS, channel) {
                Some(sink) => to_f32(sink, samples),
                None => samples.fill(0.0),
            }
        }
        let first = io.next_frame();
        let rendered = io.process(&mut PlanarBlock {
            input: &self.input,
            output: &mut self.output,
            frames,
        });
        if io.next_frame() > first {
            let origin = block.time().0.wrapping_sub(first);
            shared.origin.store(origin, Relaxed);
        }
        for (channel, samples) in (0..).zip(&self.output) {
            if let Some(source) = block.source(OUTPUTS, channel) {
                to_24_bit(&samples[..frames], source);
            }
        }
        if !(rendered && self.send.load(Acquire)) {
            shared.withheld.fetch_add(1, Relaxed);
            self.withhold.withhold(block);
        }
    }
}

impl AppLink {
    /// Gives an engine's I/O side to the app. The app installs it at its
    /// next cycle. First drops the I/O sides that the app gave back. It
    /// clears `send`: the new engine sends no protected flow until the role
    /// sets it again.
    ///
    /// # Errors
    ///
    /// The app has not taken the earlier I/O sides: `io` comes back.
    pub fn attach(&mut self, io: IoSide) -> Result<(), IoSide> {
        while let Ok(old) = self.retired.pop() {
            drop(old);
        }
        self.send.store(false, Release);
        self.attach.push(io).map_err(|PushError::Full(io)| io)
    }

    pub fn counters(&self) -> AudioCounters {
        self.shared.counters()
    }

    /// The engine configuration that matches the device: the system rate
    /// of `adoption`, the last cycle size and [`CHANNELS`] inputs and
    /// outputs. `None` when the device is not adopted or has run no cycle.
    pub fn plan_config(&self, adoption: Adoption) -> Option<PlanConfig> {
        let Adoption::Adopted { sample_rate, .. } = adoption else {
            return None;
        };
        let rate = match sample_rate {
            tunnel_types::SampleRate::Hz48000 => SampleRate::Hz48000,
            tunnel_types::SampleRate::Hz96000 => SampleRate::Hz96000,
        };
        Some(PlanConfig {
            rate,
            block: self.counters().block?,
            io: IoChannels {
                inputs: CHANNELS,
                outputs: CHANNELS,
            },
        })
    }

    /// The network thread's current `SCHED_FIFO` level on Linux.
    /// Reads procfs on the control thread; None means normal or unknown priority.
    pub fn io_priority(&self) -> Option<i32> {
        #[cfg(target_os = "linux")]
        {
            let thread = self.shared.thread.load(Relaxed);
            if thread == 0 {
                return None;
            }
            let stat = std::fs::read_to_string(format!("/proc/self/task/{thread}/stat")).ok()?;
            let fields: Vec<_> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            // Fields 40 and 41 are rt_priority and policy; this slice starts at 3.
            if fields.get(38)? != &"1" {
                return None;
            }
            fields.get(37)?.parse().ok()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    pub(super) fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// The map from presentation time to the attached engine's input
    /// frames.
    pub fn frame_map(&self) -> FrameMap {
        FrameMap(Arc::clone(&self.shared))
    }
}

/// Maps a presentation time of "Lambda inputs" (Tunnel media time at the
/// sink) to the input frame of the attached engine. The app sets the
/// origin at each cycle that the engine takes. A source sample of media
/// time m reaches the sink at presentation time m + L, where L is the
/// declared latency of its flow.
#[derive(Clone, Debug)]
pub struct FrameMap(Arc<Shared>);

impl FrameMap {
    /// The engine input frame of presentation time `time`, or `None`
    /// before the engine took a cycle or for a time before its frame 0.
    pub fn frame(&self, time: u64) -> Option<u64> {
        let origin = self.0.origin.load(Relaxed);
        (origin != UNMAPPED && time >= origin).then(|| time - origin)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
    use lambda_engine::runtime::{Lead, Step};
    use lambda_engine::{DEFAULT_HISTORY, Engine, EngineConfig};
    use lambda_model::{ClockSource, Show, ShowId};
    use lambda_protocol::EngineId;
    use tunnel_host::audio::{AudioBuffers, AudioLayout};
    use tunnel_types::{MediaTime, SystemId};

    use super::*;
    use crate::tunnel::Endpoints;
    use crate::tunnel::protect::NoWithhold;

    fn engine(frames: u16) -> Engine {
        let config = PlanConfig {
            rate: SampleRate::Hz96000,
            block: BlockFrames::new(frames).unwrap(),
            io: IoChannels {
                inputs: CHANNELS,
                outputs: CHANNELS,
            },
        };
        let show = Show::new(ShowId::generate(), "app", config.rate, ClockSource::Tunnel);
        lambda_engine::start(
            EngineConfig {
                engine: EngineId(show.id.0),
                plan: config,
                fx: lambda_engine::FxKinds::default(),
                aes67: true,
                policy: Policy {
                    pool: NonZeroU16::MIN,
                    workers: WorkerChoice::All,
                    budget: BudgetPercent::DEFAULT,
                },
                realtime: None,
                costs: CostModel::free(config.rate, config.block),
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

    /// Runs one cycle of `frames` and steps `lead`.
    fn cycle(app: &mut EngineApp, lead: &mut Lead, frames: usize) -> Step {
        run(app, frames);
        lead.step()
    }

    /// Runs one cycle of `frames`.
    fn run(app: &mut EngineApp, frames: usize) {
        run_at(app, frames, 0);
    }

    /// Runs one cycle of `frames` at presentation time `time`.
    fn run_at(app: &mut EngineApp, frames: usize, time: u64) {
        let endpoints = Endpoints::generate();
        let layout = AudioLayout::new(&endpoints.decls());
        let mut buffers = AudioBuffers::new(&layout);
        app.process(&mut buffers.block(&layout, MediaTime(time), frames));
    }

    /// The gain compensation seam: a presentation time maps to
    /// the engine input frame of that sample. A cycle that the engine
    /// dropped (an overrun) has no frames, so the cycle after it takes the
    /// next frame.
    #[test]
    fn the_frame_map_follows_the_cycles_that_the_engine_took() {
        let (mut app, mut link) =
            EngineApp::new(Box::new(NoWithhold), Arc::new(AtomicBool::new(true)));
        let map = link.frame_map();
        let mut engine = engine(12);
        link.attach(engine.io).map_err(|_| "attach").unwrap();
        assert_eq!(map.frame(5_000), None, "no cycle yet");
        run_at(&mut app, 12, 5_000);
        assert_eq!(map.frame(5_000), Some(0));
        assert_eq!(map.frame(5_011), Some(11));
        assert_eq!(map.frame(4_999), None);
        run_at(&mut app, 12, 5_012);
        // The lead took neither block: the rings are full, this one drops.
        run_at(&mut app, 12, 5_024);
        assert_eq!(map.frame(5_024), Some(24));
        assert_eq!(engine.lead.step(), Step::Ran);
        assert_eq!(engine.lead.step(), Step::Ran);
        run_at(&mut app, 12, 5_036);
        assert_eq!(
            map.frame(5_036),
            Some(24),
            "the dropped cycle has no frames"
        );
    }

    /// Counts the cycles that the app marks as not rendered.
    struct Marks(Arc<AtomicU64>);

    impl CycleWithhold for Marks {
        fn withhold(&mut self, _block: &mut Block<'_>) {
            self.0.fetch_add(1, Relaxed);
        }
    }

    /// Plan section 08, "Main health": every cycle that the engine did not
    /// render is marked, so receivers never play valid silence from it.
    #[test]
    fn every_cycle_that_the_engine_did_not_render_is_withheld() {
        let marks = Arc::new(AtomicU64::new(0));
        let send = Arc::new(AtomicBool::new(true));
        let (mut app, mut link) =
            EngineApp::new(Box::new(Marks(Arc::clone(&marks))), Arc::clone(&send));
        let marked = |app: &mut EngineApp, frames| {
            let before = marks.load(Relaxed);
            run(app, frames);
            marks.load(Relaxed) - before
        };

        // The engine is down (a start failure, a DSP fault backoff, DspHalted).
        assert_eq!(marked(&mut app, 12), 1);

        let mut engine = engine(12);
        link.attach(engine.io).map_err(|_| "attach").unwrap();
        assert!(!send.load(Relaxed), "a new engine waits for the role");
        send.store(true, Relaxed);
        assert_eq!(marked(&mut app, 12), 1, "no block exists before the first");
        assert_eq!(engine.lead.step(), Step::Ran);
        assert_eq!(marked(&mut app, 12), 0, "a rendered cycle is sent");

        // The lead missed its block: it was late, or a DSP task failed.
        assert_eq!(marked(&mut app, 12), 1);
        assert_eq!(engine.lead.step(), Step::Ran);
        assert_eq!(engine.lead.step(), Step::Ran);
        assert_eq!(marked(&mut app, 12), 0);

        // The role does not let it send: a show that is not admitted, or
        // an engine that follows and is not ready.
        send.store(false, Relaxed);
        assert_eq!(engine.lead.step(), Step::Ran);
        assert_eq!(marked(&mut app, 12), 1);
        send.store(true, Relaxed);

        // A cycle of another size.
        assert_eq!(marked(&mut app, 24), 1);

        // The host stopped the engine after a DSP fault.
        engine.control.stop();
        assert_eq!(marked(&mut app, 12), 1);
        assert_eq!(link.counters().withheld, marks.load(Relaxed));
    }

    /// The host restarts the engine when the cycle size changes: a cycle
    /// that does not fit the attached engine plays silence and is counted,
    /// `plan_config` reports the new size, and an attached engine of that
    /// size replaces the old one, which comes back to the control side.
    #[test]
    fn a_new_cycle_size_needs_a_new_engine() {
        let (mut app, mut link) =
            EngineApp::new(Box::new(NoWithhold), Arc::new(AtomicBool::new(true)));
        let adopted = Adoption::Adopted {
            system: SystemId([1; 16]),
            sample_rate: tunnel_types::SampleRate::Hz96000,
            ptp_domain: 0,
        };
        assert_eq!(link.plan_config(adopted), None);

        let mut small = engine(12);
        link.attach(small.io).map_err(|_| "attach").unwrap();
        assert_eq!(cycle(&mut app, &mut small.lead, 12), Step::Ran);
        assert_eq!(cycle(&mut app, &mut small.lead, 24), Step::Idle);
        let counters = link.counters();
        assert_eq!((counters.cycles, counters.skipped), (2, 1));
        let config = link.plan_config(adopted).unwrap();
        assert_eq!(config.block.get(), 24);
        assert_eq!(link.plan_config(Adoption::Unadopted), None);

        let mut large = engine(24);
        link.attach(large.io).map_err(|_| "attach").unwrap();
        assert_eq!(cycle(&mut app, &mut large.lead, 24), Step::Ran);
        assert_eq!(link.counters().skipped, 1);
        assert_eq!(app.io.as_ref().map(IoSide::frames), Some(24));
        assert_eq!(link.retired.slots(), 1, "the old I/O side came back");
    }
}
