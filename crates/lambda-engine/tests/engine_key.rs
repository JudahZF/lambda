//! Side-chain keys through the offline runner (architecture section 5,
//! "Side-chain keys"): a keyed strip runs after its key strip in the same
//! block, the key is aligned with the audio at the instance (or used late
//! and reported), the render does not depend on the worker count, a key
//! that makes a cycle is refused, and a keyed instance costs its key.

#![allow(
    clippy::cast_precision_loss,
    reason = "test signals use small frame counts"
)]

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, ParamId, SampleRate, Width, db_to_gain, gain_to_db};
use lambda_engine::FxKinds;
use lambda_engine::cost::{Op, OpCount};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Layout, PlanConfig, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, DirectTap, Edit,
    FxId, FxInstance, InputPatch, IoChannel, KeySource, ModelError, OutputPatch, OutputSource,
    Show, ShowId, SourceSide, StripRef, Tap,
};
use lambda_protocol::{KeyLag, Request, Response, Transaction};

const BLOCK: u16 = 64;

fn config(workers: u16, inputs: u16, outputs: u16) -> OfflineConfig {
    OfflineConfig {
        block: BlockFrames::new(BLOCK).expect("a valid block size"),
        io: IoChannels { inputs, outputs },
        workers: NonZeroU16::new(workers).expect("at least one worker"),
        fx: FxKinds::default(),
    }
}

fn empty() -> Show {
    Show::new(
        ShowId::generate(),
        "Keys",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    )
}

/// A mono channel on input `input`.
fn channel(show: &mut Show, name: &str, input: u16) -> ChannelId {
    let channel = Channel::new(ChannelId::generate(), name, Width::Mono);
    show.patch.inputs.push(InputPatch {
        channel: channel.id,
        side: SourceSide::A,
        input: IoChannel(input),
    });
    let id = channel.id;
    show.channels.push(channel);
    id
}

/// Puts a new instance of `kind` with `values` at insert `index` of
/// `strip`, keyed from `key`, and returns its ID.
fn insert(
    show: &mut Show,
    strip: StripRef,
    index: usize,
    kind: FxKind,
    values: &[(u16, f32)],
    key: Option<KeySource>,
) -> FxId {
    let mut fx = FxInstance::new(FxId::generate(), kind, Width::Mono);
    for &(id, value) in values {
        fx.params.0.insert(ParamId(id), value);
    }
    fx.key = key;
    let inserts = match strip {
        StripRef::Channel(id) => {
            &mut show
                .channels
                .iter_mut()
                .find(|c| c.id == id)
                .unwrap()
                .inserts
        }
        StripRef::Bus(id) => &mut show.buses.iter_mut().find(|b| b.id == id).unwrap().inserts,
    };
    inserts[index] = Some(fx.id);
    let id = fx.id;
    show.fx.push(fx);
    id
}

fn direct(show: &mut Show, channel: ChannelId, output: u16) {
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel,
            tap: DirectTap::PostFader,
        },
        output: IoChannel(output),
        group: None,
    });
}

fn key(strip: ChannelId, tap: DirectTap) -> KeySource {
    KeySource {
        strip: StripRef::Channel(strip),
        tap,
    }
}

/// Planar input: channel 0 from `first`, channel 1 from `second`.
fn input(frames: usize, first: impl Fn(usize) -> f32, second: impl Fn(usize) -> f32) -> Planar {
    let mut input = Planar::new(2, frames);
    for (n, sample) in input.channel_mut(0).iter_mut().enumerate() {
        *sample = first(n);
    }
    for (n, sample) in input.channel_mut(1).iter_mut().enumerate() {
        *sample = second(n);
    }
    input
}

/// The RMS level of `samples`, in dBFS.
fn rms_db(samples: &[f32]) -> f32 {
    let power = samples.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / samples.len() as f64;
    #[allow(clippy::cast_possible_truncation, reason = "a level in dB")]
    gain_to_db(power.sqrt() as f32)
}

/// Music on channel A with a compressor keyed from the announcer on
/// channel B: A falls while B plays and comes back after the release.
#[test]
fn a_keyed_compressor_ducks_music_while_the_announcer_plays() {
    let mut show = empty();
    let music = channel(&mut show, "music", 0);
    let voice = channel(&mut show, "voice", 1);
    let ducker = [(1, -40.0), (2, 20.0), (3, 5.0), (4, 100.0), (5, 0.0)];
    insert(
        &mut show,
        StripRef::Channel(music),
        0,
        FxKind::Compressor,
        &ducker,
        Some(key(voice, DirectTap::PreFader)),
    );
    direct(&mut show, music, 0);
    let mut engine = Offline::new(show, config(2, 2, 1)).expect("the show starts");
    let rate = 48_000;
    let signal = input(
        4 * rate,
        |n| 0.1 * (std::f32::consts::TAU * 440.0 * n as f32 / 48_000.0).sin(),
        |n| {
            if (rate..2 * rate).contains(&n) {
                0.5
            } else {
                0.0
            }
        },
    );
    let output = engine.render(&signal);
    let music_out = output.channel(0);
    let window = |tenths: usize| {
        let start = tenths * rate / 10;
        rms_db(&music_out[start..start + 4_800])
    };
    let before = window(5);
    let during = window(15);
    let after = window(35);
    assert!(
        (before - gain_to_db(0.1 / 2.0_f32.sqrt())).abs() < 0.1,
        "{before}"
    );
    // The key at -6 dBFS is 34 dB over the threshold: about 32 dB down.
    assert!(before - during > 25.0, "ducked by {} dB", before - during);
    assert!(
        (after - before).abs() < 0.1,
        "back after the release: {after}"
    );
}

/// A band kind's case: kind, values, and the music and key frequency.
type BandCase = (FxKind, &'static [(u16, f32)], f32);

/// The band kinds through the engine: a de-esser, a dynamic EQ band and a
/// multiband band on music, keyed from a second channel, cut the music
/// only while the key has signal in their band.
#[test]
fn keyed_band_kinds_cut_music_while_their_key_plays() {
    let rate = 48_000;
    let cases: [BandCase; 3] = [
        (FxKind::DeEsser, &[(2, -40.0), (3, 12.0)], 6_500.0),
        (
            FxKind::DynamicEq,
            &[
                (34, 1_000.0),
                (36, 4.0),
                (38, -30.0),
                (39, 20.0),
                (40, -12.0),
            ],
            1_000.0,
        ),
        (FxKind::Multiband, &[(49, -40.0), (50, 20.0)], 2_000.0),
    ];
    for (kind, values, hz) in cases {
        let mut show = empty();
        let music = channel(&mut show, "music", 0);
        let voice = channel(&mut show, "voice", 1);
        insert(
            &mut show,
            StripRef::Channel(music),
            0,
            kind,
            values,
            Some(key(voice, DirectTap::PreFader)),
        );
        direct(&mut show, music, 0);
        let mut engine = Offline::new(show, config(2, 2, 1)).expect("the show starts");
        // Quiet music that would trigger the band on its own; the key
        // plays a louder tone in the band during the second second.
        let tone = |n: usize| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin();
        let signal = input(
            3 * rate,
            |n| 0.03 * tone(n),
            |n| {
                if (rate..2 * rate).contains(&n) {
                    0.5 * tone(n)
                } else {
                    0.0
                }
            },
        );
        let output = engine.render(&signal);
        let window = |tenths: usize| {
            let start = tenths * rate / 10;
            rms_db(&output.channel(0)[start..start + 4_800])
        };
        let (before, during) = (window(8), window(18));
        let music_db = gain_to_db(0.03 / 2.0_f32.sqrt());
        assert!((before - music_db).abs() < 0.1, "{kind:?} before: {before}");
        assert!(
            before - during > 6.0,
            "{kind:?} cut by {} dB",
            before - during
        );
    }
}

/// The gate's open and closed level at the output sample of a step.
struct Edge {
    closed: f32,
    open: f32,
}

/// A gate on channel A (input 0, constant 0.5) keyed from channel B
/// (input 1, a step to 0.5 at `step`). `before` inserts a character
/// compressor (32 frames) before the gate on A; `limited` puts a limiter
/// (72 frames) on B. Returns the latency, the output of A and the key lags.
fn gate_render(
    tap: DirectTap,
    before: bool,
    limited: bool,
    step: usize,
) -> (usize, Vec<f32>, Vec<KeyLag>) {
    let mut show = empty();
    let a = channel(&mut show, "a", 0);
    let b = channel(&mut show, "b", 1);
    let mut position = 0;
    if before {
        // Threshold 0 dB and colour 0: an exact 32-frame delay at 0.5.
        insert(
            &mut show,
            StripRef::Channel(a),
            0,
            FxKind::CharacterCompressor,
            &[(2, 0.0), (8, 0.0)],
            None,
        );
        position = 1;
    }
    let gate = [
        (1, -30.0),
        (2, 80.0),
        (3, 0.05),
        (4, 0.0),
        (5, 5.0),
        (6, 0.0),
    ];
    insert(
        &mut show,
        StripRef::Channel(a),
        position,
        FxKind::Gate,
        &gate,
        Some(key(b, tap)),
    );
    if limited {
        insert(
            &mut show,
            StripRef::Channel(b),
            0,
            FxKind::Limiter,
            &[],
            None,
        );
    }
    direct(&mut show, a, 0);
    let mut engine = Offline::new(show, config(2, 2, 1)).expect("the show starts");
    let latency = usize::try_from(engine.control().latency()).expect("a small latency");
    let lags = engine.control().capabilities().key_lags;
    let signal = input(step * 2, |_| 0.5, |n| if n >= step { 0.5 } else { 0.0 });
    (latency, engine.render(&signal).channel(0).to_vec(), lags)
}

/// The output sample where the gate starts to open.
fn opening(output: &[f32]) -> usize {
    let edge = Edge {
        closed: 0.5 * db_to_gain(-80.0),
        open: 0.5,
    };
    let settled = output.len() / 4;
    assert!(
        (output[settled] / edge.closed - 1.0).abs() < 1e-3,
        "closed: {}",
        output[settled]
    );
    let first = (settled..output.len())
        .find(|&n| output[n] > edge.closed * 1.01)
        .expect("the gate opens");
    assert!((output[output.len() - 1] - edge.open).abs() < 1e-5);
    first
}

/// The alignment rule: a key is delayed to the audio at its instance, so
/// the gate opens at the output sample where the step of B plays, at the
/// declared latency L: `step + L`. With a 32-frame insert before the gate,
/// L grows by 32 and the key is delayed by 32. With a 72-frame limiter on
/// B's pre-fader tap the key is 72 frames late: the gate opens at
/// `step + L + 72`, and the capabilities report the lag. B's pre-insert
/// tap has no lag.
#[test]
fn a_keyed_gate_opens_at_the_aligned_sample() {
    let step = 6_000;
    let (latency, output, lags) = gate_render(DirectTap::PreFader, false, false, step);
    assert_eq!(latency, usize::from(BLOCK));
    assert_eq!(opening(&output), step + latency);
    assert!(lags.is_empty());

    let (latency, output, lags) = gate_render(DirectTap::PreFader, true, false, step);
    assert_eq!(latency, usize::from(BLOCK) + 32);
    assert_eq!(opening(&output), step + latency);
    assert!(lags.is_empty());

    let (latency, output, lags) = gate_render(DirectTap::PreFader, false, true, step);
    assert_eq!(
        latency,
        usize::from(BLOCK),
        "B has no output: its limiter is not on a path"
    );
    assert_eq!(opening(&output), step + latency + 72);
    assert_eq!(lags.len(), 1);
    assert_eq!(lags[0].frames, 72);

    let (latency, output, lags) = gate_render(DirectTap::PreInsert, false, true, step);
    assert_eq!(opening(&output), step + latency);
    assert!(lags.is_empty());

    // The post-fader tap is aligned like the pre-fader tap.
    let (latency, output, _) = gate_render(DirectTap::PostFader, true, false, step);
    assert_eq!(opening(&output), step + latency);
}

/// A show with each key shape: a channel keyed from a channel, a bus keyed
/// from a channel, a channel keyed from a bus and a key from the own
/// strip's pre-insert tap.
fn keyed_show() -> Show {
    let mut show = empty();
    let a = channel(&mut show, "a", 0);
    let b = channel(&mut show, "b", 1);
    let c = channel(&mut show, "c", 0);
    let group = Bus::new(
        BusId::generate(),
        BusPreset::Group,
        Width::Mono,
        BusProfile::In32,
    );
    let main = Bus::new(
        BusId::generate(),
        BusPreset::Main,
        Width::Mono,
        BusProfile::In32,
    );
    let (group_id, main_id) = (group.id, main.id);
    show.buses.extend([group, main]);
    for (strip, bus) in [(b, group_id), (a, main_id), (c, main_id)] {
        let channel = show.channels.iter_mut().find(|ch| ch.id == strip).unwrap();
        channel.sends.push(BusSend::new(bus, Tap::PostFader));
    }
    let squash = [(1, -30.0), (2, 8.0), (3, 1.0), (4, 60.0)];
    insert(
        &mut show,
        StripRef::Channel(a),
        0,
        FxKind::Compressor,
        &squash,
        Some(key(b, DirectTap::PreFader)),
    );
    insert(
        &mut show,
        StripRef::Channel(a),
        1,
        FxKind::Expander,
        &[],
        Some(key(a, DirectTap::PreInsert)),
    );
    insert(
        &mut show,
        StripRef::Bus(main_id),
        0,
        FxKind::DualExpander,
        &[],
        Some(key(c, DirectTap::PostFader)),
    );
    insert(
        &mut show,
        StripRef::Channel(c),
        0,
        FxKind::Gate,
        &[(1, -50.0)],
        Some(KeySource {
            strip: StripRef::Bus(group_id),
            tap: DirectTap::PostFader,
        }),
    );
    insert(
        &mut show,
        StripRef::Bus(group_id),
        0,
        FxKind::CharacterCompressor,
        &[],
        None,
    );
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(main_id),
        output: IoChannel(0),
        group: None,
    });
    direct(&mut show, a, 1);
    show.validate().expect("the keyed show is valid");
    show
}

fn noise(frames: usize) -> Planar {
    let mut seed = 0x1234_5678_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
    };
    let mut input = Planar::new(2, frames);
    for sample in input.iter_mut().flatten() {
        *sample = next();
    }
    input
}

/// Determinism: every key shape renders bit-identical with 1, 2 and 8
/// workers, and a keyed strip runs in a later layer than its key strip.
#[test]
fn keyed_shows_render_the_same_with_one_two_and_eight_workers() {
    let show = keyed_show();
    let plan = PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(BLOCK).expect("valid"),
        io: IoChannels {
            inputs: 2,
            outputs: 2,
        },
    };
    // Levels: B 0; A (keyed from B) and Group (fed by B) 1; C (keyed from
    // Group) 2; Main (fed by A and C, keyed from C) 3; then the outputs.
    let keyed_layers = Layout::new(&show, plan, FxKinds::default()).costs().len();
    let mut unkeyed = show.clone();
    for fx in &mut unkeyed.fx {
        fx.key = None;
    }
    let unkeyed_layers = Layout::new(&unkeyed, plan, FxKinds::default())
        .costs()
        .len();
    assert_eq!(
        unkeyed_layers, 4,
        "channels, the buses, the outputs and the assembly"
    );
    assert_eq!(keyed_layers, 6, "two more layers for the keyed strips");

    let input = noise(8_192);
    let reference = Offline::new(show.clone(), config(1, 2, 2))
        .expect("the show starts")
        .render(&input);
    assert!(reference.iter().flatten().any(|sample| sample.abs() > 0.01));
    for workers in [2, 8] {
        let output = Offline::new(show.clone(), config(workers, 2, 2))
            .expect("the show starts")
            .render(&input);
        assert_eq!(output, reference, "{workers} workers changed the output");
    }
}

/// A key that would make a cycle is refused with the instance's name, and
/// the running plan and show stay: the render goes on bit for bit.
#[test]
fn a_key_that_makes_a_cycle_is_refused_and_the_plan_stays() {
    let show = keyed_show();
    let compressor = (show.fx.iter())
        .find(|fx| fx.kind == FxKind::Compressor)
        .expect("the compressor on A")
        .id;
    let main = (show.buses.iter())
        .find(|bus| bus.preset == BusPreset::Main)
        .expect("main")
        .id;
    let input = noise(4_096);
    let mut reference = Offline::new(show.clone(), config(2, 2, 2)).expect("the show starts");
    let mut engine = Offline::new(show.clone(), config(2, 2, 2)).expect("the show starts");
    assert_eq!(engine.render(&input), reference.render(&input));

    // A sends to Main, so A cannot key from Main.
    let response = engine.request(Request::Transaction(Transaction {
        base: engine.control().revision(),
        edits: vec![Edit::SetKey {
            fx: compressor,
            key: Some(KeySource {
                strip: StripRef::Bus(main),
                tap: DirectTap::PreFader,
            }),
        }],
    }));
    let Response::Invalid { error, .. } = response else {
        panic!("the cycle is refused: {response:?}");
    };
    assert_eq!(error, ModelError::KeyCycle(compressor));
    assert_eq!(*engine.control().show(), show);
    assert_eq!(engine.render(&input), reference.render(&input));
}

/// Admission prices a keyed instance: its strip's task costs one source op
/// at the key width more than without the key.
#[test]
fn a_keyed_instance_costs_its_key() {
    let show = keyed_show();
    let plan = PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(BLOCK).expect("valid"),
        io: IoChannels {
            inputs: 2,
            outputs: 2,
        },
    };
    let sources = |show: &Show| -> u32 {
        (Layout::new(show, plan, FxKinds::default()).costs().iter())
            .flatten()
            .flat_map(|task| task.ops.iter())
            .filter(|OpCount { op, .. }| *op == Op::Source(Width::Mono))
            .map(|item| item.count)
            .sum()
    };
    let mut unkeyed = show.clone();
    for fx in &mut unkeyed.fx {
        fx.key = None;
    }
    let keys = u32::try_from(show.fx.iter().filter(|fx| fx.key.is_some()).count()).expect("few");
    assert_eq!(keys, 4);
    assert_eq!(sources(&show), sources(&unkeyed) + keys);
}
