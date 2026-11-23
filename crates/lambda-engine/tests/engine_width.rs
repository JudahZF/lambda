//! Width changes in a running engine (`Edit::SetWidth`, architecture
//! section 5):
//!
//! - A strip whose width changes is new to the plan: its strip state,
//!   sends, kernels and rack start again at the new width with the show's
//!   values.
//! - The old path fades down first (the 5 ms strip fade, on every tap of
//!   the strip), the plan swaps, and the rebuilt path fades up from zero.
//!   So no output steps: not on a send into main and not on a direct
//!   output. Once the fades end, the engine plays exactly what a fresh
//!   engine with the new show plays.
//! - A rack ends and a new one opens at the new width.

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_engine::rack::fake::{FAKE_GAIN, FakeRacks, fake_catalog};
use lambda_engine::rack::{Qualification, RackConfig, RackRules};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, DirectTap, Edit,
    FxId, FxInstance, InputPatch, IoChannel, OutputPatch, OutputSource, Show, ShowId, SourceSide,
    StripRef, Tap,
};
use lambda_protocol::{Request, Response, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
/// Blocks that the old path plays after the edit: the 5 ms strip fade (240
/// frames) in blocks of 64.
const HOLD: usize = 4;
/// From the swap until the rebuilt path plays as a fresh engine does: the
/// 10 ms fade-in of its fader, with one block to spare.
const FADE: usize = 480 + FRAMES;
/// The largest step between two output samples, at any time: the slope of
/// the inputs (at most 0.0144 per frame; 0.0154 after the compressor and
/// the EQ, whose boost is above the inputs), plus a fade (at most 0.5 / 240
/// per frame). A cut of either path steps by up to its peak, 0.25 or more.
const STEP: f32 = 0.02;

/// Input 0 and input 1: two sines, so each side is its own signal.
fn input(side: usize, frame: usize) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "frames stay below 2^24")]
    let t = frame as f32 / 48_000.0;
    let (amplitude, hz) = if side == 0 {
        (0.5, 220.0)
    } else {
        (0.3, 330.0)
    };
    amplitude * (std::f32::consts::TAU * hz * t).sin()
}

/// Channel `channel` at `width` on input 0, with a compressor that works and an
/// EQ with a boost; a direct pre-fader output at output 0 and a post-fader
/// send to a stereo main at outputs 2 and 3.
fn show(channel: ChannelId, width: Width) -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Width",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut ch = Channel::new(channel, "Ch", width);
    let main = BusId::generate();
    ch.sends.push(BusSend::new(main, Tap::PostFader));
    for (index, (kind, key, value)) in [
        (FxKind::Compressor, "threshold_db", -30.0),
        (FxKind::Eq4, "band2_gain_db", 6.0),
    ]
    .into_iter()
    .enumerate()
    {
        let id = FxId::generate();
        let mut fx = FxInstance::new(id, kind, width);
        let desc = kind.params().iter().find(|d| d.key == key).unwrap();
        fx.params.0.insert(desc.id, value);
        ch.inserts[index] = Some(id);
        show.fx.push(fx);
    }
    show.channels.push(ch);
    show.buses.push(Bus::new(
        main,
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In32,
    ));
    show.patch.inputs.push(InputPatch {
        channel,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    let output = |source, n| OutputPatch {
        source,
        output: IoChannel(n),
        group: None,
    };
    show.patch.outputs = vec![
        output(
            OutputSource::Direct {
                channel,
                tap: DirectTap::PreFader,
            },
            0,
        ),
        output(OutputSource::Bus(main), 2),
    ];
    show.validate().unwrap();
    show
}

fn config(workers: u16, outputs: u16) -> OfflineConfig {
    OfflineConfig {
        block: BlockFrames::new(BLOCK).unwrap(),
        io: IoChannels { inputs: 2, outputs },
        workers: NonZeroU16::new(workers).unwrap(),
        fx: FxKinds::default(),
    }
}

/// An engine and the frame of its next input block.
struct Run {
    offline: Offline,
    frame: usize,
}

impl Run {
    /// Renders `blocks` blocks of [`input`] from the current frame.
    fn render(&mut self, blocks: usize) -> Planar {
        let mut planar = Planar::new(2, blocks * FRAMES);
        for side in 0..2 {
            for (i, sample) in planar.channel_mut(side).iter_mut().enumerate() {
                *sample = input(side, self.frame + i);
            }
        }
        self.frame += blocks * FRAMES;
        self.offline.render(&planar)
    }

    fn set_width(&mut self, strip: StripRef, width: Width) {
        let base = self.offline.control().revision();
        let response = self.offline.request(Request::Transaction(Transaction {
            base,
            edits: vec![Edit::SetWidth { strip, width }],
        }));
        assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    }
}

/// What a fresh engine with the channel at `width` plays, from `frame`.
fn fresh(channel: ChannelId, width: Width, frame: usize, blocks: usize) -> Planar {
    let offline = Offline::new(show(channel, width), config(1, 4)).unwrap();
    Run { offline, frame }.render(blocks)
}

/// Asserts that `a` from frame `from` equals `b` from frame `to`, bit for
/// bit, on output `side`.
fn same_bits(a: &Planar, from: usize, b: &Planar, to: usize, side: usize, what: &str) {
    let (a, b) = (&a.channel(side)[from..], &b.channel(side)[to..]);
    let len = a.len().min(b.len());
    let differ = (0..len).find(|&i| a[i].to_bits() != b[i].to_bits());
    assert_eq!(differ, None, "{what}, output {side}");
}

/// The largest step between neighbour samples of `samples`.
fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// A mono channel with a compressor and an EQ becomes stereo in a running
/// engine, and later mono again. Each change fades the old path down and
/// the rebuilt path up: no output steps by more than [`STEP`] at any time.
/// After the fades, the pre-fader direct output and main play exactly what
/// a fresh engine with the new width plays: both input sides through the
/// same settings, at the declared latency. Output is bit-identical for 1, 2
/// and 8 workers.
#[test]
fn a_running_channel_changes_width_and_plays_both_sides_at_the_same_latency() {
    let ch = ChannelId::generate();
    let strip = StripRef::Channel(ch);
    let (before, change, back) = (40, 60, 60);
    let mut renders = Vec::new();
    for workers in [1, 2, 8] {
        let offline = Offline::new(show(ch, Width::Mono), config(workers, 4)).unwrap();
        let latency = offline.control().latency();
        let mut run = Run { offline, frame: 0 };
        let mono = run.render(before);
        run.set_width(strip, Width::Stereo);
        assert_eq!(run.offline.control().latency(), latency);
        let stereo = run.render(change);
        run.set_width(strip, Width::Mono);
        let mono_again = run.render(back);
        assert_eq!(run.offline.control().latency(), latency);
        renders.push([mono, stereo, mono_again]);
    }
    for render in &renders[1..] {
        for (a, b) in render.iter().zip(&renders[0]) {
            for side in 0..4 {
                same_bits(a, 0, b, 0, side, "the same render for 1, 2 and 8 workers");
            }
        }
    }
    let [mono, stereo, mono_again] = &renders[0];

    // No step on any output, from the end of the engine's start through
    // both changes.
    for side in 0..4 {
        let samples: Vec<f32> = (mono.channel(side)[2 * FRAMES..].iter())
            .chain(stereo.channel(side))
            .chain(mono_again.channel(side))
            .copied()
            .collect();
        let step = largest_step(&samples);
        assert!(step < STEP, "output {side} steps by {step}");
    }

    // The rebuilt path starts at the swap (one block late) from silence.
    let swap = (HOLD + 1) * FRAMES;
    for side in 0..4 {
        let at_swap = stereo.channel(side)[swap].abs();
        assert!(at_swap < STEP / 10.0, "output {side} starts from silence");
    }

    // After the fades, the stereo channel plays as a fresh stereo engine
    // does, on both sides of its direct output and on main.
    let reference = fresh(ch, Width::Stereo, (before + HOLD) * FRAMES, change - HOLD);
    for side in 0..4 {
        same_bits(
            stereo,
            swap + FADE,
            &reference,
            FRAMES + FADE,
            side,
            "stereo",
        );
    }
    for side in [0, 1] {
        assert!(
            largest_step(&stereo.channel(side)[swap + FADE..]) > 0.001,
            "side {side} plays"
        );
    }
    assert_ne!(
        stereo.channel(0)[swap + FADE..],
        stereo.channel(1)[swap + FADE..]
    );

    // Back at mono: the mono path plays as a fresh mono engine does, and
    // output 1 has no source.
    let reference = fresh(
        ch,
        Width::Mono,
        (before + change + HOLD) * FRAMES,
        back - HOLD,
    );
    for side in [0, 2, 3] {
        same_bits(
            mono_again,
            swap + FADE,
            &reference,
            FRAMES + FADE,
            side,
            "mono again",
        );
    }
    assert!(mono_again.channel(1)[swap..].iter().all(|s| *s == 0.0));
}

/// A width change ends the strip's rack and opens a new one at the new
/// width, with the same plug-in, value and state. The new rack plays wet
/// on both sides once it runs; the old one gets no more requests.
#[test]
fn a_width_change_ends_the_rack_and_opens_one_at_the_new_width() {
    let ch = ChannelId::generate();
    let mut show = Show::new(
        ShowId::generate(),
        "Rack width",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut channel = Channel::new(ch, "Ch", Width::Mono);
    let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog().remove(0));
    let data = fx.plugin.as_mut().unwrap();
    // Gain 0.5, so wet audio differs from the dry fallback.
    data.values.0.insert(FAKE_GAIN, 0.25);
    data.state = vec![7, 7].into();
    channel.inserts[0] = Some(fx.id);
    let id = fx.id;
    show.fx.push(fx);
    show.channels.push(channel);
    show.patch.inputs.push(InputPatch {
        channel: ch,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: ch,
            tap: DirectTap::PreFader,
        },
        output: IoChannel(0),
        group: None,
    });
    let fake = FakeRacks::new();
    let block = BlockFrames::new(BLOCK).unwrap();
    let rules = RackRules {
        qualified: vec![Qualification {
            platform: fake_catalog()[0].platform,
            block,
            floor: std::time::Duration::ZERO,
        }],
        mixed: Vec::new(),
        vm: Vec::new(),
        max_workers: 16,
        worker_cores: true,
        costs: Vec::new(),
        versions: None,
    };
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
        editors: None,
    };
    let offline = Offline::with_racks(show, config(1, 2), Some(racks)).unwrap();
    let mut run = Run { offline, frame: 0 };
    run.render(20);
    let old = fake.rack(id).unwrap();
    assert_eq!((fake.opened(), old.width()), (1, Width::Mono));

    run.set_width(StripRef::Channel(ch), Width::Stereo);
    // The old rack runs while its strip fades down.
    run.render(HOLD + 1);
    let new = fake.rack(id).unwrap();
    assert_eq!(fake.opened(), 2, "a new rack");
    assert_eq!((new.ids(), new.width()), ([id].as_slice(), Width::Stereo));
    let published = old.published();
    let output = run.render(20);
    assert_eq!(
        old.published(),
        published,
        "the old rack gets no more requests"
    );
    assert!(new.published() > 0);
    let report = run.offline.control().racks();
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].fx, vec![id]);

    // Wet: half of each input side, at the declared latency.
    let latency = usize::try_from(run.offline.control().latency()).unwrap();
    let end = output.frames();
    for side in [0, 1] {
        for frame in end - 2 * FRAMES..end {
            let expected = 0.5 * input(side, (21 + HOLD) * FRAMES + frame - latency);
            let got = output.channel(side)[frame];
            assert!(
                (got - expected).abs() < 1e-6,
                "side {side} frame {frame}: {got}"
            );
        }
    }
}
