//! End-to-end real-time test: a simulated I/O thread, the lead thread and
//! the control thread run a live engine while the control thread commits
//! transactions and parameter sets.
//!
//! - Real-time rules (architecture section 4): the I/O side, the lead and
//!   every pool helper run under `assert_no_alloc`. The show also uses
//!   every strip input and send rule, a DCA group, a mute group and the
//!   monitor section of the cue bus, the signal generator and talkback,
//!   and moves them during audio (a member edit and a generator
//!   destination edit too). An allocation or a free
//!   there aborts the test binary. Each added channel runs with the FX
//!   detail meters of its inserts, the output meters and an analyser tap
//!   on, through every plan swap. Each added channel is a metered tap too
//!   (loudness, with its stereo copy), with a goniometer, as the main bus
//!   is for the whole test. Each added channel also changes to
//!   stereo, so a width change swaps the plan too. Its compressor keys
//!   from another channel and its gate from its own pre-insert tap, with
//!   key listen on the compressor: a plan swap that adds side-chain keys
//!   and a later channel layer. Its removal fades its sends, its direct
//!   output and the key listen out before the plan without them installs.
//! - One block of latency (section 5): the simulated device waits for the
//!   lead after each block, so no block is late. A unity-gain path (input 0
//!   to the main bus to output 0) must then play every input block exactly
//!   one block later, bit for bit, through every plan swap.
//! - Admission: a transaction that does not fit is rejected, names what it
//!   adds, changes nothing, and the audio continues.

use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lambda_dsp::{FxKind, ParamId, SampleRate, Width};
use lambda_engine::control::{ClientId, Origin, Outgoing};
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::exec::WorkerHooks;
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::runtime::{IoBlock, IoSide, Lead, Step};
use lambda_engine::{EngineConfig, EngineControl, start};
use lambda_model::{
    Bus, BusId, BusParam, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam,
    ChannelTemplate, ClockSource, CueId, CueParam, Dca, DcaId, DirectTap, Edit, FxId, FxInstance,
    GeneratorParam, GroupRef, InputPatch, InsertSlot, IoChannel, KeySource, LoudnessTap, MuteGroup,
    MuteGroupId, ObjectRef, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, ParamValues,
    PreFaderPoint, Ramp, SendParam, Show, ShowId, Signal, Solo, SourceSide, StereoMode, StripRef,
    TalkbackParam, Tap, TemplateFx, TemplateId,
};
use lambda_protocol::{
    EngineId, EngineMessage, Limit, MeterTap, Request, Response, SpectrumTap, StateMode, Subscribe,
    Transaction,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: SampleRate = SampleRate::Hz48000;
const BLOCK: u16 = 128;
/// Template channels added and removed during audio.
const CYCLES: usize = 6;
/// The cycle that also sends the oversized transaction.
const OVERSIZED_CYCLE: usize = 3;
/// The longest that the control thread waits for the audio threads.
const TIMEOUT: Duration = Duration::from_mins(1);

/// Guards each helper block against allocation.
struct NoAlloc;

static HELPER_BLOCKS: AtomicU64 = AtomicU64::new(0);

impl WorkerHooks for NoAlloc {
    type Guard<'a> = ();

    fn start(&self, _worker: usize) {}

    fn block(&self, block: impl FnOnce()) {
        HELPER_BLOCKS.fetch_add(1, Relaxed);
        assert_no_alloc(block);
    }
}

/// What the audio threads report to the control thread. Atomics only.
#[derive(Default)]
struct Probe {
    /// I/O blocks done.
    io_blocks: AtomicU64,
    /// Blocks that the lead ran.
    lead_blocks: AtomicU64,
    /// Set by the control thread: the I/O thread stops.
    finish: AtomicBool,
    /// Output blocks of the unity path that were not the previous input
    /// block.
    wrong_blocks: AtomicU64,
    /// The first such block, or `u64::MAX`.
    first_wrong: AtomicU64,
    /// Output samples (any output) that were not finite.
    non_finite: AtomicU64,
}

/// The unity-path test signal at frame `t`: exact in `f32`, and different
/// in each of 32 consecutive blocks.
fn signal(t: u64) -> f32 {
    // `t % 4096 + 1` fits 13 bits, so the conversion and the division by a
    // power of two are exact.
    f32::from(u16::try_from(t % 4096 + 1).unwrap_or(0)) / 4096.0
}

/// The host block exposes one channel at a time, as an audio backend does.
struct AudioBlock<'a> {
    input: &'a [Vec<f32>],
    output: &'a mut [Vec<f32>],
}

impl IoBlock for AudioBlock<'_> {
    fn input(&self, channel: usize) -> Option<&[f32]> {
        self.input.get(channel).map(Vec::as_slice)
    }

    fn output(&mut self, channel: usize) -> Option<&mut [f32]> {
        self.output.get_mut(channel).map(Vec::as_mut_slice)
    }

    fn output_channels(&self) -> usize {
        self.output.len()
    }
}

/// The simulated device. One block per loop: input block N in, block N−1
/// out, then wait until the lead has run block N.
fn io_thread(mut io: IoSide, probe: &Probe) {
    let frames = io.frames();
    let mut input = [vec![0.0_f32; frames], vec![0.0_f32; frames]];
    let mut output: [Vec<f32>; 6] = std::array::from_fn(|_| vec![0.0_f32; frames]);
    let mut noise = 0x2545_f491_u32;
    let mut block = 0_u64;
    let frames_u64 = u64::try_from(frames).unwrap_or(u64::MAX);
    while !probe.finish.load(Acquire) {
        for (t, sample) in (block * frames_u64..).zip(input[0].iter_mut()) {
            *sample = signal(t);
        }
        for sample in &mut input[1] {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            *sample = f32::from((noise >> 16) as u16) / 262_144.0 - 0.125;
        }
        assert_no_alloc(|| {
            io.process(&mut AudioBlock {
                input: &input,
                output: &mut output,
            });
        });
        let late = block.checked_sub(1).map(|previous| previous * frames_u64);
        let exact = [&output[0], &output[2]].into_iter().all(|side| {
            (0..).zip(side).all(|(i, sample)| {
                let expected = late.map_or(0.0, |start| signal(start + i));
                sample.to_bits() == expected.to_bits()
            })
        });
        if !exact {
            probe.wrong_blocks.fetch_add(1, Relaxed);
            let _ = probe
                .first_wrong
                .compare_exchange(u64::MAX, block, Relaxed, Relaxed);
        }
        let bad = output.iter().flatten().filter(|s| !s.is_finite()).count();
        probe
            .non_finite
            .fetch_add(u64::try_from(bad).unwrap_or(u64::MAX), Relaxed);
        block += 1;
        probe.io_blocks.store(block, Release);
        while probe.lead_blocks.load(Acquire) < block && !probe.finish.load(Acquire) {
            thread::yield_now();
        }
    }
}

/// The DSP lead thread: steps the lead under the allocation guard until the
/// runtime stops. The lead is dropped after the loop, outside the guard.
fn lead_thread(mut lead: Lead, probe: &Probe) {
    loop {
        match assert_no_alloc(|| lead.step()) {
            Step::Ran => {
                probe.lead_blocks.fetch_add(1, Release);
            }
            Step::Idle => thread::yield_now(),
            Step::Stopped => break,
        }
    }
}

/// The fixture show: input 0 → `sig` → main → output 0 at unity gain, and
/// input 1 → `fx` → aux → output 1.
///
/// The strip input and send rules run beside them: a stereo channel `wide`
/// (inputs 0 and 1, M/S at 60 % width) sends pre-fader, and `fx` sends
/// post-fader, to a stereo bus `stage` that takes its pre-fader sources
/// before the inserts, does not follow pan, and has trim, polarity and a
/// delay.
///
/// A DCA holds `fx`, `wide` and `stage`; a mute group holds `wide`. The cue
/// bus plays on outputs 3 and 4, with `fx` on PFL and `wide` on AFL. The
/// generator feeds `aux` and `stage`; talkback takes input 1 to `stage`.
struct Fixture {
    show: Show,
    fx: ChannelId,
    aux: BusId,
    wide: ChannelId,
    stage: BusId,
    dca: DcaId,
    mute: MuteGroupId,
}

impl Fixture {
    fn new() -> Self {
        let mut show = Show::new(ShowId::generate(), "Live", RATE, ClockSource::Tunnel);
        let main = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Mono,
            BusProfile::In32,
        );
        let aux = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            BusProfile::In32,
        );
        let mut sig = Channel::new(ChannelId::generate(), "sig", Width::Mono);
        sig.sends.push(BusSend::new(main.id, Tap::PostFader));
        let mut fx = Channel::new(ChannelId::generate(), "fx", Width::Mono);
        fx.sends.push(BusSend::new(aux.id, Tap::PreFader));
        for (channel, input) in [(sig.id, 0), (fx.id, 1)] {
            show.patch.inputs.push(InputPatch {
                channel,
                side: SourceSide::A,
                input: IoChannel(input),
            });
        }
        for (bus, output) in [(main.id, 0), (aux.id, 1)] {
            show.patch.outputs.push(OutputPatch {
                source: OutputSource::Bus(bus),
                output: IoChannel(output),
                group: None,
            });
        }
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: sig.id,
                tap: DirectTap::PreInsert,
            },
            output: IoChannel(2),
            group: None,
        });
        let mut stage = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Stereo,
            BusProfile::In32,
        );
        stage.pre_point = PreFaderPoint::BeforeInserts;
        stage.follow_pan = false;
        stage.trim_db = -3.0;
        stage.invert = [false, true];
        stage.delay_ms = 120.0;
        let mut wide = Channel::new(ChannelId::generate(), "wide", Width::Stereo);
        wide.stereo_mode = StereoMode::MidSide;
        wide.stereo_width = 60.0;
        wide.sends.push(BusSend::new(stage.id, Tap::PreFader));
        fx.sends.push(BusSend::new(stage.id, Tap::PostFader));
        show.patch.inputs.push(InputPatch {
            channel: wide.id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        let (fx_id, aux_id, wide_id, stage_id) = (fx.id, aux.id, wide.id, stage.id);
        fx.solo = Solo::Pfl;
        wide.solo = Solo::Afl;
        show.channels.extend([sig, fx, wide]);
        // Main is a metered tap for the whole test.
        show.loudness.taps.push(LoudnessTap {
            strip: StripRef::Bus(main.id),
            tap: MeterTap::PostFader,
        });
        show.buses.extend([main, aux, stage]);
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Cue(CueId::A),
            output: IoChannel(3),
            group: None,
        });
        let mut dca = Dca::new(DcaId::generate(), "Kit");
        dca.members = vec![
            StripRef::Channel(fx_id),
            StripRef::Channel(wide_id),
            StripRef::Bus(stage_id),
        ];
        let mut mute = MuteGroup::new(MuteGroupId::generate(), "Band");
        mute.members = vec![StripRef::Channel(wide_id)];
        let (dca_id, mute_id) = (dca.id, mute.id);
        show.dcas.push(dca);
        show.mute_groups.push(mute);
        show.generator.buses = vec![aux_id, stage_id];
        show.talkback.input = Some(IoChannel(1));
        show.talkback.buses = vec![stage_id];
        show.validate().expect("the fixture show is valid");
        Self {
            show,
            fx: fx_id,
            aux: aux_id,
            wide: wide_id,
            stage: stage_id,
            dca: dca_id,
            mute: mute_id,
        }
    }
}

/// The control thread's side of the test: the engine control, one client
/// that subscribes to meters, and the fixture objects that it changes.
struct Driver {
    control: EngineControl,
    probe: Arc<Probe>,
    client: ClientId,
    out: Vec<Outgoing>,
    fixture: Fixture,
    template: ChannelTemplate,
    /// The delay on the aux bus, if there is one.
    delay: Option<FxId>,
}

impl Driver {
    fn request(&mut self, request: Request) -> Response {
        let origin = Origin::Client(self.client);
        self.control
            .handle(origin, request, Instant::now(), &mut self.out)
    }

    fn transaction(&mut self, edits: Vec<Edit>) -> Response {
        let base = self.control.revision();
        self.request(Request::Transaction(Transaction { base, edits }))
    }

    fn accept(&mut self, edits: Vec<Edit>) {
        let response = self.transaction(edits);
        assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    }

    fn commit_sets(&mut self, sets: Vec<ParamSet>) {
        let response = self.request(Request::Set(sets));
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
    }

    /// Ticks the control side until `done` holds for the messages that it
    /// sent, or panics after [`TIMEOUT`].
    fn tick_until(&mut self, what: &str, mut done: impl FnMut(&Probe, &[Outgoing]) -> bool) {
        let start = Instant::now();
        loop {
            self.out.clear();
            self.control.tick(Instant::now(), &mut self.out);
            if done(&self.probe, &self.out) {
                return;
            }
            if start.elapsed() > TIMEOUT {
                self.probe.finish.store(true, Release);
                panic!("timed out waiting for {what}");
            }
            thread::sleep(Duration::from_micros(200));
        }
    }

    /// Ticks while the audio threads run `blocks` more blocks.
    fn run_blocks(&mut self, blocks: u64) {
        let target = self.probe.io_blocks.load(Acquire) + blocks;
        self.tick_until("audio blocks", |probe, _| {
            probe.io_blocks.load(Acquire) >= target
        });
    }

    /// Asks for the strip meters of `added`, the detail meters of
    /// `inserts`, the cue and output meters, the spectrum of `channel`
    /// before its fader, and key listen on its compressor (the last insert).
    fn subscribe_views(&mut self, added: &[ChannelId], channel: ChannelId, inserts: &[FxId]) {
        let response = self.request(Request::Subscribe(Subscribe {
            meters: added.iter().map(|&id| StripRef::Channel(id)).collect(),
            fx: inserts.to_vec(),
            cue: true,
            outputs: true,
            spectrum: Some(SpectrumTap::Strip(
                StripRef::Channel(channel),
                MeterTap::PreFader,
            )),
            listen: inserts.last().copied(),
            loudness: true,
            goniometer: Some(metered(channel)),
            ..Subscribe::default()
        }));
        assert!(matches!(response, Response::Subscribed(_)), "{response:?}");
    }

    /// Keys the template channel's compressor from the `fx` channel before
    /// its fader and its gate from its own pre-insert tap: a plan swap
    /// that adds keys, a later layer and a key delay.
    fn key_inserts(&mut self, inserts: &[FxId]) {
        let tap = |strip, tap| Some(KeySource { strip, tap });
        let gate = inserts[1];
        let compressor = inserts[3];
        let own = self
            .control
            .show()
            .fx_owner(gate)
            .expect("the gate is placed");
        self.accept(vec![
            Edit::SetKey {
                fx: compressor,
                key: tap(StripRef::Channel(self.fixture.fx), DirectTap::PreFader),
            },
            Edit::SetKey {
                fx: gate,
                key: tap(own, DirectTap::PreInsert),
            },
        ]);
        self.run_blocks(10);
    }

    /// Ticks until meter frames show `channel` with input signal, the
    /// detail meters of its first insert, and its spectrum. Meters come from
    /// the installed plan only, so this proves that the lead runs a plan
    /// with the channel, its detail meters and its analyser tap.
    fn wait_for_meter(&mut self, channel: ChannelId, first: FxId) {
        let strip = StripRef::Channel(channel);
        let (mut input, mut detail, mut spectrum, mut loud) = (false, false, false, false);
        self.tick_until("the new channel's meters", |_, out| {
            for outgoing in out {
                let EngineMessage::Meters(frame) = &outgoing.message else {
                    continue;
                };
                input |= frame.strips.iter().any(|meters| {
                    meters.strip == strip && meters.input.iter().any(|db| db.is_finite())
                });
                detail |= frame
                    .fx
                    .iter()
                    .any(|fx| fx.fx == first && fx.input.iter().any(|db| db.is_finite()));
                spectrum |= frame
                    .spectrum
                    .as_ref()
                    .is_some_and(|spectrum| spectrum.bands.iter().any(|band| band.is_finite()));
                loud |= frame.loudness.iter().any(|meter| {
                    meter.tap == metered(channel) && meter.true_peak.iter().any(|db| db.is_finite())
                });
            }
            input && detail && spectrum && loud
        });
    }

    /// Adds template channel `id` on input 1 into the aux bus. Returns its
    /// FX in insert order.
    fn add_template_channel(&mut self, id: ChannelId) -> Vec<FxId> {
        let mut channel = Channel::new(id, "added", Width::Mono);
        channel
            .sends
            .push(BusSend::new(self.fixture.aux, Tap::PreFader));
        let mut inserts = Vec::new();
        let mut edits = self
            .template
            .edits(channel, 2, || {
                let fx = FxId::generate();
                inserts.push(fx);
                fx
            })
            .expect("the template fits");
        edits.push(Edit::PatchInput(InputPatch {
            channel: id,
            side: SourceSide::A,
            input: IoChannel(1),
        }));
        edits.push(Edit::SetLoudnessTap {
            tap: metered(id),
            on: true,
        });
        // A direct output (outputs 4 and 5 once stereo) that fades in here
        // and out when the channel goes.
        edits.push(Edit::PatchOutput(OutputPatch {
            source: OutputSource::Direct {
                channel: id,
                tap: DirectTap::PostFader,
            },
            output: IoChannel(4),
            group: None,
        }));
        self.accept(edits);
        inserts
    }

    /// Makes the added channel stereo on inputs 0 and 1: a plan swap with
    /// new kernels at the new width.
    fn make_stereo(&mut self, id: ChannelId) {
        self.accept(vec![
            Edit::SetWidth {
                strip: StripRef::Channel(id),
                width: Width::Stereo,
            },
            Edit::PatchInput(InputPatch {
                channel: id,
                side: SourceSide::A,
                input: IoChannel(0),
            }),
        ]);
        self.run_blocks(10);
    }

    /// Moves the aux path: ramps, switches and FX parameters.
    fn move_aux_path(&mut self, added: ChannelId, inserts: &[FxId], mute: bool) {
        let fx = self.fixture.fx;
        let aux = self.fixture.aux;
        let send = ParamRef::Send {
            from: StripRef::Channel(fx),
            to: aux,
            param: SendParam::Level,
        };
        self.commit_sets(vec![
            set(
                ParamRef::Channel(fx, ChannelParam::Fader),
                ParamValue::Number(-12.0),
                40,
            ),
            set(send, ParamValue::Number(-3.0), 25),
            set(
                ParamRef::Bus(aux, BusParam::Fader),
                ParamValue::Number(-2.0),
                0,
            ),
            set(
                ParamRef::Channel(added, ChannelParam::Mute),
                ParamValue::Switch(mute),
                0,
            ),
            set(ParamRef::FxBypass(inserts[1]), ParamValue::Switch(true), 0),
            set(
                ParamRef::Fx(inserts[3], ParamId(1)),
                ParamValue::Number(-30.0),
                0,
            ),
        ]);
        self.move_strip_inputs(mute);
    }

    /// Moves the strip input and send rules: stereo mode and width, bus
    /// trim, polarity, delay and follow pan, a mute with pre-fader sends,
    /// and the pre-fader point of the stage bus (a new plan).
    fn move_strip_inputs(&mut self, flip: bool) {
        let wide = self.fixture.wide;
        let stage = self.fixture.stage;
        let mode = if flip {
            StereoMode::RightLeft
        } else {
            StereoMode::MidSide
        };
        self.commit_sets(vec![
            set(
                ParamRef::Channel(wide, ChannelParam::StereoMode),
                ParamValue::Number(f32::from(mode.code())),
                0,
            ),
            set(
                ParamRef::Channel(wide, ChannelParam::StereoWidth),
                ParamValue::Number(if flip { 0.0 } else { 100.0 }),
                30,
            ),
            set(
                ParamRef::Channel(wide, ChannelParam::Mute),
                ParamValue::Switch(flip),
                0,
            ),
            set(
                ParamRef::Bus(stage, BusParam::Trim),
                ParamValue::Number(if flip { 6.0 } else { -6.0 }),
                20,
            ),
            set(
                ParamRef::Bus(stage, BusParam::InvertLeft),
                ParamValue::Switch(flip),
                0,
            ),
            set(
                ParamRef::Bus(stage, BusParam::Delay),
                ParamValue::Number(if flip { 680.0 } else { 3.0 }),
                0,
            ),
            set(
                ParamRef::Bus(stage, BusParam::FollowPan),
                ParamValue::Switch(flip),
                0,
            ),
        ]);
        let point = if flip {
            PreFaderPoint::AfterInserts
        } else {
            PreFaderPoint::BeforeInserts
        };
        self.accept(vec![Edit::SetPreFaderPoint { bus: stage, point }]);
    }

    /// Moves the groups and the monitor section: a DCA fader ramp, the DCA
    /// mute, the mute group, a member edit (no new plan), dim, mono and a
    /// PFL trim ramp.
    fn move_groups(&mut self, flip: bool) {
        let (dca, mute) = (self.fixture.dca, self.fixture.mute);
        self.commit_sets(vec![
            set(
                ParamRef::DcaFader(dca),
                ParamValue::Number(if flip { -12.0 } else { 0.0 }),
                30,
            ),
            set(ParamRef::DcaMute(dca), ParamValue::Switch(flip), 0),
            set(ParamRef::MuteGroup(mute), ParamValue::Switch(!flip), 0),
            set(ParamRef::Cue(CueParam::Dim), ParamValue::Switch(flip), 0),
            set(
                ParamRef::Cue(CueParam::DimLevel),
                ParamValue::Number(if flip { -30.0 } else { -10.0 }),
                0,
            ),
            set(ParamRef::Cue(CueParam::Mono), ParamValue::Switch(!flip), 0),
            set(
                ParamRef::Cue(CueParam::PflTrim),
                ParamValue::Number(if flip { -12.0 } else { 0.0 }),
                20,
            ),
        ]);
        self.accept(vec![Edit::SetMember {
            group: GroupRef::Dca(dca),
            strip: StripRef::Bus(self.fixture.aux),
            member: flip,
        }]);
    }

    /// Moves the generator (every kind, the level and a frequency ramp) and
    /// talkback, takes the generator off `aux` or back (a plan swap during
    /// a tone), and changes dim on talkback (no plan).
    fn move_signals(&mut self, flip: bool) {
        let generator = |param| ParamRef::Generator(param);
        let talkback = |param| ParamRef::Talkback(param);
        self.commit_sets(vec![
            set(generator(GeneratorParam::On), ParamValue::Switch(true), 0),
            set(
                generator(GeneratorParam::Kind),
                ParamValue::Number(if flip { 2.0 } else { 0.0 }),
                0,
            ),
            set(
                generator(GeneratorParam::Frequency),
                ParamValue::Number(if flip { 100.0 } else { 5_000.0 }),
                20,
            ),
            set(
                generator(GeneratorParam::Level),
                ParamValue::Number(if flip { -30.0 } else { -20.0 }),
                0,
            ),
            set(talkback(TalkbackParam::On), ParamValue::Switch(flip), 0),
            set(
                talkback(TalkbackParam::Level),
                ParamValue::Number(if flip { -6.0 } else { 0.0 }),
                20,
            ),
        ]);
        self.accept(vec![
            Edit::SetSignalBus {
                signal: Signal::Generator,
                bus: self.fixture.aux,
                on: !flip,
            },
            Edit::SetTalkbackDim(flip),
        ]);
    }

    /// Creates a delay on the aux bus, or removes it.
    fn toggle_aux_delay(&mut self) {
        let edit = match self.delay.take() {
            None => {
                let fx = FxInstance::new(FxId::generate(), FxKind::Delay, Width::Mono);
                self.delay = Some(fx.id);
                Edit::CreateFx {
                    fx,
                    slot: InsertSlot {
                        strip: StripRef::Bus(self.fixture.aux),
                        index: 0,
                    },
                }
            }
            Some(fx) => Edit::RemoveFx(fx),
        };
        self.accept(vec![edit]);
    }

    /// Sends the oversized transaction: it must be rejected, name every
    /// object it adds, and change nothing.
    fn reject_oversized(&mut self) {
        let show = self.control.show().clone();
        let revision = self.control.revision();
        let load = self.control.capabilities().budget.load;
        let (edits, added) = oversized(0);
        let Response::Rejected(rejected) = self.transaction(edits) else {
            panic!("the oversized transaction must be rejected");
        };
        let budget = rejected
            .reasons
            .iter()
            .find(|reason| reason.limit == Limit::DspBudget)
            .expect("a dsp-budget reason");
        let mut named = budget.objects.clone();
        named.sort_unstable();
        assert_eq!(named, added, "the reason names every added object");
        assert_eq!(rejected.revision, revision);
        assert_eq!(self.control.show(), &show);
        assert_eq!(self.control.revision(), revision);
        assert_eq!(self.control.capabilities().budget.load, load);
    }
}

/// HPF, gate, 4-band EQ, compressor.
fn template() -> ChannelTemplate {
    let fx = |kind| {
        Some(TemplateFx {
            kind,
            params: ParamValues::defaults(kind),
            bypass: false,
            disabled: false,
            uncompensated: false,
        })
    };
    ChannelTemplate {
        id: TemplateId::generate(),
        name: "Template".into(),
        inserts: vec![
            fx(FxKind::HpLp),
            fx(FxKind::Gate),
            fx(FxKind::Eq4),
            fx(FxKind::Compressor),
        ],
    }
}

/// Thirty-two stereo channels with four reverbs each: far over the DSP
/// budget of the estimate cost model at two workers. Returns the edits and
/// the objects they add.
fn oversized(at: u32) -> (Vec<Edit>, Vec<ObjectRef>) {
    let mut edits = Vec::new();
    let mut added = Vec::new();
    for index in 0..32 {
        let channel = Channel::new(ChannelId::generate(), format!("Big {index}"), Width::Stereo);
        let strip = StripRef::Channel(channel.id);
        added.push(ObjectRef::Channel(channel.id));
        edits.push(Edit::AddChannel { channel, at });
        for slot in 0..4 {
            let fx = FxInstance::new(FxId::generate(), FxKind::Reverb, Width::Stereo);
            added.push(ObjectRef::Fx(fx.id));
            edits.push(Edit::CreateFx {
                fx,
                slot: InsertSlot { strip, index: slot },
            });
        }
    }
    added.sort_unstable();
    (edits, added)
}

/// A parameter set. `ramp_ms` 0 is no ramp (switches take no ramp).
fn set(target: ParamRef, value: ParamValue, ramp_ms: u32) -> ParamSet {
    ParamSet {
        target,
        value,
        ramp: Ramp::from_ms(ramp_ms).filter(|ramp| *ramp != Ramp::ZERO),
    }
}

/// Starts the engine for `fixture` with the estimate cost model and a pool
/// of two, and its audio threads.
fn start_live(fixture: Fixture, probe: &Arc<Probe>) -> (Driver, [JoinHandle<()>; 2]) {
    let plan = PlanConfig {
        rate: RATE,
        block: BlockFrames::new(BLOCK).expect("a valid block size"),
        io: IoChannels {
            inputs: 2,
            outputs: 6,
        },
    };
    let config = EngineConfig {
        engine: EngineId(fixture.show.id.0),
        plan,
        fx: lambda_engine::FxKinds::default(),
        aes67: true,
        policy: Policy {
            pool: NonZeroU16::new(2).expect("two workers"),
            workers: WorkerChoice::All,
            budget: BudgetPercent::DEFAULT,
        },
        realtime: None,
        costs: CostModel::estimate(plan.rate, plan.block),
        backends: Vec::new(),
        store: None,
        history: 64,
        racks: None,
    };
    let engine = start(config, fixture.show.clone(), NoAlloc).expect("the engine starts");
    let io = {
        let probe = Arc::clone(probe);
        let io = engine.io;
        thread::spawn(move || io_thread(io, &probe))
    };
    let lead = {
        let probe = Arc::clone(probe);
        let lead = engine.lead;
        thread::spawn(move || lead_thread(lead, &probe))
    };
    let driver = Driver {
        control: engine.control,
        probe: Arc::clone(probe),
        client: ClientId(1),
        out: Vec::new(),
        fixture,
        template: template(),
        delay: None,
    };
    (driver, [io, lead])
}

/// The metered tap of an added channel: before its fader.
fn metered(channel: ChannelId) -> LoudnessTap {
    LoudnessTap {
        strip: StripRef::Channel(channel),
        tap: MeterTap::PreFader,
    }
}

#[test]
fn live_engine_takes_transactions_and_sets_during_audio_without_allocation_or_glitches() {
    let probe = Arc::new(Probe {
        first_wrong: AtomicU64::new(u64::MAX),
        ..Probe::default()
    });
    let (mut driver, [io, lead]) = start_live(Fixture::new(), &probe);
    assert_eq!(
        driver.control.latency(),
        u32::from(BLOCK),
        "the fixture has no FX latency: one block"
    );

    let added: Vec<ChannelId> = (0..CYCLES).map(|_| ChannelId::generate()).collect();
    let subscribed = driver.request(Request::Subscribe(Subscribe {
        state: StateMode::Off,
        meters: added.iter().map(|&id| StripRef::Channel(id)).collect(),
        telemetry: false,
        midi: false,
        ..Subscribe::default()
    }));
    assert!(
        matches!(subscribed, Response::Subscribed(_)),
        "{subscribed:?}"
    );
    driver.run_blocks(50);

    let fx_fader = ParamRef::Channel(driver.fixture.fx, ChannelParam::Fader);
    for (cycle, &id) in added.iter().enumerate() {
        let inserts = driver.add_template_channel(id);
        driver.subscribe_views(&added, id, &inserts);
        driver.key_inserts(&inserts);
        driver.move_aux_path(id, &inserts, cycle % 2 == 1);
        driver.move_groups(cycle % 2 == 0);
        driver.move_signals(cycle % 2 == 0);
        driver.wait_for_meter(id, inserts[0]);
        driver.make_stereo(id);
        driver.toggle_aux_delay();
        if cycle == OVERSIZED_CYCLE {
            driver.reject_oversized();
        }
        driver.commit_sets(vec![set(fx_fader, ParamValue::Number(0.0), 20)]);
        driver.run_blocks(10);
        driver.accept(vec![Edit::RemoveChannel(id)]);
        driver.run_blocks(10);
    }
    driver.run_blocks(50);

    probe.finish.store(true, Release);
    io.join().expect("the I/O thread ends");
    driver.control.shutdown();
    lead.join().expect("the lead thread ends");

    let blocks = probe.io_blocks.load(Acquire);
    assert!(blocks > 200, "only {blocks} blocks ran");
    assert_eq!(
        probe.wrong_blocks.load(Acquire),
        0,
        "the unity path was not one block late from block {}",
        probe.first_wrong.load(Acquire)
    );
    assert_eq!(probe.non_finite.load(Acquire), 0);
    assert!(
        HELPER_BLOCKS.load(Acquire) > 0,
        "the helper must run guarded blocks"
    );
}
