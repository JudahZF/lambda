//! Width changes in a running engine (`Edit::SetWidth`, architecture
//! section 5):
//!
//! - A strip whose width changes is new to the plan: its strip state,
//!   sends, kernels and rack start again at the new width with the show's
//!   values. So from the swap the engine plays exactly what a fresh engine
//!   with the new show plays, apart from the fade-in of the rebuilt path.
//! - The rebuilt path fades in from off, as a new strip or send does. The
//!   old path stops at the swap, as a removed strip's path does: the step
//!   there is the old signal. A direct output has no fade, so its signal
//!   changes at the swap, as it starts at once on a new channel.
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
    FxId, FxInstance, InputPatch, InsertCount, IoChannel, OutputPatch, OutputSource, Show, ShowId,
    SourceSide, StripRef, Tap,
};
use lambda_protocol::{Request, Response, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
/// The 10 ms fade-in of a rebuilt path at 48 kHz, with one block to spare.
const FADE: usize = 480 + FRAMES;
/// The largest step between two output samples while the signal plays:
/// the slope of the inputs (at most 0.0144 per frame) through the EQ boost
/// (at most 2x), plus the fade-in (at most 0.5 / 480 per frame).
const STEP: f32 = 0.035;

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
    let mut ch = Channel::new(channel, "Ch", width, InsertCount::Four);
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
/// engine, and later mono again. From each swap, the pre-fader direct
/// output plays exactly what a fresh engine with the new width plays: both
/// input sides through the same settings, at the declared latency. The
/// post-fader path into main fades in from off and then plays exactly the
/// fresh engine's signal. Output is bit-identical for 1, 2 and 8 workers.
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

    // From the swap (one block late), the stereo channel plays as a fresh
    // stereo engine does. Its pre-fader direct output has no fade.
    let reference = fresh(ch, Width::Stereo, before * FRAMES, change);
    for side in [0, 1] {
        same_bits(stereo, FRAMES, &reference, FRAMES, side, "direct, stereo");
        assert!(
            largest_step(&stereo.channel(side)[FRAMES..]) > 0.001,
            "side {side} plays"
        );
    }
    assert_ne!(stereo.channel(0)[FRAMES..], stereo.channel(1)[FRAMES..]);
    for side in [2, 3] {
        same_bits(
            stereo,
            FRAMES + FADE,
            &reference,
            FRAMES + FADE,
            side,
            "main, stereo",
        );
    }

    // The post-fader path: the old path stops at the swap (the step there
    // is no larger than the old signal), and the new one starts from
    // silence and fades in with no step above STEP.
    for side in [2, 3] {
        let old = &mono.channel(side)[mono.frames() - 2 * FRAMES..];
        assert!(largest_step(old) < STEP, "the old path plays smoothly");
        let peak = old
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        let cut = (stereo.channel(side)[FRAMES] - stereo.channel(side)[FRAMES - 1]).abs();
        assert!(cut <= peak + STEP, "main {side}: only the old path stops");
        let new = &stereo.channel(side)[FRAMES..FRAMES + 2 * FADE];
        assert!(
            new[0].abs() < STEP / 10.0,
            "main {side} starts from silence"
        );
        assert!(
            largest_step(new) < STEP,
            "main {side} fades in without a step"
        );
        let fade_end = stereo.channel(side)[FRAMES + FADE..]
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(fade_end > 0.1, "main {side} plays after the fade");
    }

    // Back at mono: the mono path plays as a fresh mono engine does, and
    // output 1 has no source.
    let reference = fresh(ch, Width::Mono, (before + change) * FRAMES, back);
    same_bits(
        mono_again,
        FRAMES,
        &reference,
        FRAMES,
        0,
        "direct, mono again",
    );
    assert!(mono_again.channel(1)[FRAMES..].iter().all(|s| *s == 0.0));
    for side in [2, 3] {
        same_bits(
            mono_again,
            FRAMES + FADE,
            &reference,
            FRAMES + FADE,
            side,
            "main, mono",
        );
    }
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
    let mut channel = Channel::new(ch, "Ch", Width::Mono, InsertCount::Four);
    let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog().remove(0));
    let data = fx.plugin.as_mut().unwrap();
    // Gain 0.5, so wet audio differs from the dry fallback.
    data.values.0.insert(FAKE_GAIN, 0.25);
    data.state = vec![7, 7];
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
        max_workers: 16,
        worker_cores: true,
    };
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
    };
    let offline = Offline::with_racks(show, config(1, 2), Some(racks)).unwrap();
    let mut run = Run { offline, frame: 0 };
    run.render(20);
    let old = fake.rack(id).unwrap();
    assert_eq!((fake.opened(), old.width()), (1, Width::Mono));

    run.set_width(StripRef::Channel(ch), Width::Stereo);
    run.render(1);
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
            let expected = 0.5 * input(side, 21 * FRAMES + frame - latency);
            let got = output.channel(side)[frame];
            assert!(
                (got - expected).abs() < 1e-6,
                "side {side} frame {frame}: {got}"
            );
        }
    }
}
