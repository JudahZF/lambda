//! Surround buses in the offline engine (`spec/dsp/base.md`, "Bus
//! formats"): the panner on a send into an N-channel bus, the LFE level,
//! the fold to stereo on the cue bus and into a stereo bus, linked dynamics
//! groups, and the same output for any worker count.

#![allow(clippy::float_cmp, reason = "the spec names exact gains")]

use std::num::NonZeroU16;
use std::time::Instant;

use lambda_dsp::surround::{FOLD_GAIN, fold_frame};
use lambda_dsp::{BusFormat, FxKind, SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::control::ClientId;
use lambda_engine::cost::{BudgetPercent, Policy, WorkerChoice, admit, calibrate};
use lambda_engine::exec::PoolConfig;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Layout, PlanConfig, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ClockSource,
    CueId, DirectTap, Edit, FxId, FxInstance, InputPatch, IoChannel, LoudnessTap, OutputPatch,
    OutputSource, ParamRef, ParamSet, ParamValue, Position, SendParam, Show, ShowId, Solo,
    SourceSide, StripRef, Tap,
};
use lambda_protocol::{EngineMessage, Limit, MeterTap, Request, Response, Subscribe, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
/// Outputs: a 12-channel bus at 0, a stereo bus or the cue bus at 12.
const OUTPUTS: u16 = 14;
/// The engine's latency with no FX: one block.
const LATE: usize = FRAMES;

/// The input of `side` that output frame `frame` plays: one block late.
fn played(side: usize, frame: usize) -> f32 {
    frame
        .checked_sub(LATE)
        .map_or(0.0, |frame| input(side, frame))
}

/// A show with one channel of `width` on inputs 0 (and 1), sending to a
/// bus of `format` patched at output 0.
fn show(width: Width, format: BusFormat) -> (Show, ChannelId, BusId) {
    let mut show = Show::new(
        ShowId::generate(),
        "Surround",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let channel = ChannelId::generate();
    let bus = BusId::generate();
    let mut ch = Channel::new(channel, "Ch", width);
    ch.sends.push(BusSend::new(bus, Tap::PostFader));
    show.channels.push(ch);
    show.buses
        .push(Bus::new(bus, BusPreset::Main, format, BusProfile::In32));
    show.patch.inputs.push(InputPatch {
        channel,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(bus),
        output: IoChannel(0),
        group: None,
    });
    (show, channel, bus)
}

fn config(workers: u16) -> OfflineConfig {
    OfflineConfig {
        block: BlockFrames::new(BLOCK).unwrap(),
        io: IoChannels {
            inputs: 2,
            outputs: OUTPUTS,
        },
        workers: NonZeroU16::new(workers).unwrap(),
        fx: FxKinds::default(),
    }
}

/// Input `side` at `frame`: two sines.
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

/// Renders `blocks` blocks of `signal` on inputs 0 and 1.
fn render(show: Show, workers: u16, blocks: usize, signal: impl Fn(usize, usize) -> f32) -> Planar {
    show.validate().unwrap();
    let mut offline = Offline::new(show, config(workers)).unwrap();
    let mut planar = Planar::new(2, blocks * FRAMES);
    for side in 0..2 {
        for (frame, sample) in planar.channel_mut(side).iter_mut().enumerate() {
            *sample = signal(side, frame);
        }
    }
    offline.render(&planar)
}

/// The channel of `format` called `label`.
fn index(format: BusFormat, label: &str) -> usize {
    (format.speakers().iter())
        .position(|speaker| speaker.label == label)
        .unwrap()
}

/// A mono source on 5.1 plays from C alone at azimuth 0 with centre share
/// 100, from L or R alone at ∓30°, from Ls or Rs alone at ∓110°; each
/// gain is exactly 1, so the channel's samples arrive unchanged. LFE gets
/// nothing.
#[test]
fn a_mono_source_on_51_plays_from_the_named_loudspeakers() {
    let format = BusFormat::Surround51;
    for (azimuth, label) in [
        (0.0, "C"),
        (-30.0, "L"),
        (30.0, "R"),
        (-110.0, "Ls"),
        (110.0, "Rs"),
    ] {
        let (mut show, ..) = show(Width::Mono, format);
        show.channels[0].position.azimuth = azimuth;
        let out = render(show, 1, 4, input);
        let only = index(format, label);
        for k in 0..format.channels() {
            for (frame, sample) in out.channel(k).iter().enumerate() {
                let expected = if k == only { played(0, frame) } else { 0.0 };
                assert_eq!(sample.to_bits(), expected.to_bits(), "{label} {k} {frame}");
            }
        }
    }
}

/// Over a grid of positions (with divergence and elevation on 5.1.4) a
/// constant mono source of 1 gives a power sum of 1 on the bus outputs.
#[test]
fn the_power_sum_of_a_send_is_one_over_a_grid() {
    let format = BusFormat::Surround514;
    for azimuth in [-170.0, -110.0, -60.0, -15.0, 0.0, 20.0, 75.0, 140.0, 180.0] {
        for (divergence, elevation, centre) in
            [(0.0, 0.0, 100.0), (50.0, 15.0, 50.0), (100.0, 45.0, 0.0)]
        {
            let (mut show, ..) = show(Width::Mono, format);
            show.channels[0].position = Position {
                azimuth,
                elevation,
                divergence,
                centre,
                spread: 30.0,
            };
            let out = render(show, 1, 2, |_, _| 1.0);
            let power: f64 = (0..format.channels())
                .map(|k| f64::from(out.channel(k)[2 * FRAMES - 1]).powi(2))
                .sum();
            assert!((power - 1.0).abs() < 1e-6, "{azimuth} {divergence} {power}");
            assert_eq!(out.channel(index(format, "LFE"))[2 * FRAMES - 1], 0.0);
        }
    }
}

/// On an LCR bus with centre share 0, a send's L and R are bit-identical
/// to the same send into a stereo bus with the same pan; C is silent.
#[test]
fn lcr_at_centre_share_zero_is_a_stereo_bus() {
    let shape = |format| {
        let (mut show, ..) = show(Width::Mono, format);
        let send = &mut show.channels[0].sends[0];
        send.tap = Tap::PreFader;
        send.pan = -35.0;
        if format == BusFormat::Lcr {
            send.position.centre = 0.0;
        }
        render(show, 1, 4, input)
    };
    let lcr = shape(BusFormat::Lcr);
    let stereo = shape(BusFormat::Stereo);
    for side in 0..2 {
        let same = lcr.channel(side).iter().zip(stereo.channel(side));
        assert!(
            same.into_iter().all(|(a, b)| a.to_bits() == b.to_bits()),
            "side {side}"
        );
    }
    assert!(lcr.channel(2).iter().all(|sample| *sample == 0.0));
}

/// Finding: the LCR compatibility rule holds over the whole grid. With
/// centre share 0, an LCR bus's L and R are bit-identical to a stereo
/// bus's, and C is silent, for a mono and a stereo channel, follow pan on
/// and off, a pre-fader and a post-fader send, and each channel pan and
/// send pan; the send gain and the fader are off unity, so the order of
/// the gains counts too.
#[test]
fn lcr_at_centre_share_zero_is_a_stereo_bus_over_the_grid() {
    let shape = |format, width, follow, tap, channel_pan: f32, send_pan: f32| {
        let (mut show, ..) = show(width, format);
        let channel = &mut show.channels[0];
        channel.pan = channel_pan;
        channel.fader_db = -3.0;
        channel.position.centre = 0.0;
        let send = &mut channel.sends[0];
        send.tap = tap;
        send.pan = send_pan;
        send.level_db = -6.0;
        if format == BusFormat::Lcr {
            send.position.centre = 0.0;
        }
        show.buses[0].follow_pan = follow;
        render(show, 1, 4, input)
    };
    for width in [Width::Mono, Width::Stereo] {
        for follow in [true, false] {
            for tap in [Tap::PreFader, Tap::PostFader] {
                for channel_pan in [-100.0, -35.0, 0.0, 60.0, 100.0] {
                    for send_pan in [-100.0, -35.0, 0.0, 100.0] {
                        let case = (width, follow, tap, channel_pan, send_pan);
                        let lcr = shape(BusFormat::Lcr, width, follow, tap, channel_pan, send_pan);
                        let stereo =
                            shape(BusFormat::Stereo, width, follow, tap, channel_pan, send_pan);
                        for side in 0..2 {
                            let same = lcr.channel(side).iter().zip(stereo.channel(side));
                            assert!(
                                same.into_iter().all(|(a, b)| a.to_bits() == b.to_bits()),
                                "{case:?}: side {side}"
                            );
                        }
                        assert!(
                            lcr.channel(2).iter().all(|sample| *sample == 0.0),
                            "{case:?}: C is silent"
                        );
                    }
                }
            }
        }
    }
}

/// A stereo channel at the default position into 5.1 plays its L on L and
/// its R on R exactly, and nothing elsewhere.
#[test]
fn a_stereo_channel_lands_on_left_and_right() {
    let format = BusFormat::Surround51;
    let (mut show, channel, _) = show(Width::Stereo, format);
    show.patch.inputs[0].channel = channel;
    let out = render(show, 1, 4, input);
    for k in 0..format.channels() {
        for (frame, sample) in out.channel(k).iter().enumerate() {
            let expected = match k {
                0 | 1 => played(k, frame),
                _ => 0.0,
            };
            assert_eq!(sample.to_bits(), expected.to_bits(), "{k} {frame}");
        }
    }
}

/// LFE gets only what the send's LFE level gives it: nothing while off, the
/// source at unity at 0 dB.
#[test]
fn lfe_plays_only_through_the_lfe_level() {
    let format = BusFormat::Surround71;
    let lfe = index(format, "LFE");
    let (show_off, ..) = show(Width::Mono, format);
    let off = render(show_off, 1, 4, input);
    assert!(off.channel(lfe).iter().all(|sample| *sample == 0.0));
    let (mut show_on, ..) = show(Width::Mono, format);
    show_on.channels[0].sends[0].lfe_db = 0.0;
    let on = render(show_on, 1, 4, input);
    for (frame, sample) in on.channel(lfe).iter().enumerate() {
        assert_eq!(sample.to_bits(), played(0, frame).to_bits());
    }
    // The main channels do not change.
    for k in (0..format.channels()).filter(|&k| k != lfe) {
        assert_eq!(on.channel(k), off.channel(k));
    }
}

/// AFL of a 5.1 bus plays its fold on the cue bus; a 5.1 bus that sends to
/// a stereo bus arrives there folded. Both are the BS.775 fold of the bus
/// output, bit for bit.
#[test]
fn the_fold_plays_on_the_cue_bus_and_into_a_stereo_bus() {
    let format = BusFormat::Surround51;
    let source = |azimuth: f32| {
        let (mut show, _, bus) = show(Width::Stereo, format);
        show.channels[0].position.azimuth = azimuth;
        show.channels[0].sends[0].lfe_db = -6.0;
        (show, bus)
    };
    // AFL on the cue bus at output 12.
    let (mut cue_show, bus) = source(60.0);
    cue_show.buses[0].solo = Solo::Afl;
    cue_show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(12),
        group: None,
    });
    let cue = render(cue_show, 1, 4, input);
    // A send to a stereo bus at output 12.
    let (mut send_show, bus2) = source(60.0);
    let _ = bus;
    let stereo = BusId::generate();
    send_show.buses[0]
        .sends
        .push(BusSend::new(stereo, Tap::PostFader));
    send_show.buses.push(Bus::new(
        stereo,
        BusPreset::Group,
        BusFormat::Stereo,
        BusProfile::In32,
    ));
    send_show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(stereo),
        output: IoChannel(12),
        group: None,
    });
    let _ = bus2;
    let sent = render(send_show, 1, 4, input);
    for out in [&cue, &sent] {
        for frame in 0..4 * FRAMES {
            let folded = fold_frame(format, |k| out.channel(k)[frame]);
            assert_eq!(
                out.channel(12)[frame].to_bits(),
                folded[0].to_bits(),
                "{frame}"
            );
            assert_eq!(
                out.channel(13)[frame].to_bits(),
                folded[1].to_bits(),
                "{frame}"
            );
        }
    }
    // The fold has C and the surrounds at 0.7071 and no LFE.
    let frame = 100;
    let lo = cue.channel(0)[frame]
        + FOLD_GAIN * cue.channel(2)[frame]
        + FOLD_GAIN * cue.channel(4)[frame];
    assert_eq!(cue.channel(12)[frame], lo);
}

/// A compressor on a 5.1 bus acts as one processor: a loud signal on L
/// alone reduces the gain of every channel by the same amount, a quiet
/// signal on Rs included.
#[test]
fn a_compressor_on_a_surround_bus_links_its_groups() {
    let format = BusFormat::Surround51;
    let (mut show, _, bus) = show(Width::Mono, format);
    show.channels[0].position.azimuth = -30.0;
    let quiet = ChannelId::generate();
    let mut rear = Channel::new(quiet, "Rear", Width::Mono);
    rear.position.azimuth = 110.0;
    rear.sends.push(BusSend::new(bus, Tap::PostFader));
    show.channels.push(rear);
    show.patch.inputs.push(InputPatch {
        channel: quiet,
        side: SourceSide::A,
        input: IoChannel(1),
    });
    let compressor = FxId::generate();
    let mut fx = FxInstance::new(compressor, FxKind::Compressor, Width::Stereo);
    let threshold = FxKind::Compressor
        .params()
        .iter()
        .find(|d| d.key == "threshold_db")
        .unwrap();
    fx.params.0.insert(threshold.id, -30.0);
    show.fx.push(fx);
    show.buses[0].inserts[0] = Some(compressor);
    let (loud, soft) = (0.9_f32, 0.01_f32);
    let out = render(show, 1, 80, |side, _| if side == 0 { loud } else { soft });
    let frame = 80 * FRAMES - 1;
    let left = out.channel(index(format, "L"))[frame] / loud;
    let back = out.channel(index(format, "Rs"))[frame] / soft;
    assert!(
        left < 0.5,
        "the compressor reduces the loud channel: {left}"
    );
    assert!(
        (left - back).abs() < 1e-5,
        "same gain on L and Rs: {left} {back}"
    );
}

/// A surround show renders bit-identically for 1, 2 and 8 workers.
#[test]
fn renders_are_the_same_for_any_worker_count() {
    let renders: Vec<Planar> = [1, 2, 8]
        .into_iter()
        .map(|workers| {
            let (mut show, _, bus) = show(Width::Stereo, BusFormat::Surround714);
            show.channels[0].position = Position {
                azimuth: 70.0,
                elevation: 20.0,
                divergence: 40.0,
                centre: 50.0,
                spread: 45.0,
            };
            show.channels[0].sends[0].lfe_db = -10.0;
            let stereo = BusId::generate();
            show.buses[0]
                .sends
                .push(BusSend::new(stereo, Tap::PostFader));
            show.buses.push(Bus::new(
                stereo,
                BusPreset::Group,
                BusFormat::Stereo,
                BusProfile::In32,
            ));
            show.patch.outputs.push(OutputPatch {
                source: OutputSource::Bus(stereo),
                output: IoChannel(12),
                group: None,
            });
            let _ = bus;
            render(show, workers, 8, input)
        })
        .collect();
    for render in &renders[1..] {
        for k in 0..usize::from(OUTPUTS) {
            assert!(
                render
                    .channel(k)
                    .iter()
                    .zip(renders[0].channel(k))
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "output {k}"
            );
        }
    }
}

/// A metered tap on a 5.1 bus meters its fold to stereo: a mono source at C
/// gives two equal sides, so the correlation is +1 (a mono tap has none).
#[test]
fn a_metered_tap_on_a_surround_bus_reads_its_fold() {
    let (mut show, _, bus) = show(Width::Mono, BusFormat::Surround51);
    let tap = LoudnessTap {
        strip: StripRef::Bus(bus),
        tap: MeterTap::PostFader,
    };
    show.loudness.taps.push(tap);
    show.validate().unwrap();
    let mut offline = Offline::new(show, config(1)).unwrap();
    let client = ClientId(1);
    let subscribe = Subscribe {
        loudness: true,
        ..Subscribe::default()
    };
    let response = offline.client(client, Request::Subscribe(subscribe));
    assert!(matches!(response, Response::Subscribed(_)), "{response:?}");
    let mut planar = Planar::new(2, 48_000);
    for (frame, sample) in planar.channel_mut(0).iter_mut().enumerate() {
        *sample = input(0, frame);
    }
    offline.render(&planar);
    let meter = (offline.take_messages().into_iter())
        .filter(|outgoing| outgoing.to == client)
        .filter_map(|outgoing| match outgoing.message {
            EngineMessage::Meters(frame) => Some(frame),
            _ => None,
        })
        .flat_map(|frame| frame.loudness)
        .rev()
        .find(|meter| meter.tap == tap)
        .expect("meters of the tap");
    let correlation = meter.correlation.expect("the fold is stereo");
    assert!(correlation > 0.99, "{meter:?}");
    assert!(meter.momentary.is_finite(), "{meter:?}");
}

/// A stereo bus becomes 5.1 in a running engine: the bus fades down, the
/// plan swaps, and the new path fades up. No output steps by more than a
/// fade's slope plus the signal's, and the bus then plays as a fresh 5.1
/// engine does.
#[test]
fn a_running_bus_changes_format_with_the_strip_fade() {
    let (show, _, bus) = show(Width::Mono, BusFormat::Stereo);
    show.validate().unwrap();
    let mut offline = Offline::new(show.clone(), config(1)).unwrap();
    let block = |offline: &mut Offline, from: usize, blocks: usize| {
        let mut planar = Planar::new(2, blocks * FRAMES);
        for (frame, sample) in planar.channel_mut(0).iter_mut().enumerate() {
            *sample = input(0, from + frame);
        }
        offline.render(&planar)
    };
    let before = block(&mut offline, 0, 20);
    let base = offline.control().revision();
    let response = offline.request(Request::Transaction(Transaction {
        base,
        edits: vec![Edit::SetBusFormat {
            bus,
            format: BusFormat::Surround51,
        }],
    }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    let after = block(&mut offline, 20 * FRAMES, 40);
    // At centre on 5.1 the source plays from C (output 2); on stereo from
    // L and R (outputs 0 and 1).
    let mut joined = Vec::new();
    for k in 0..3 {
        joined.clear();
        joined.extend_from_slice(before.channel(k));
        joined.extend_from_slice(after.channel(k));
        let step = joined
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.02, "output {k} steps by {step}");
    }
    let tail = 20 * FRAMES;
    for (frame, sample) in after.channel(2)[tail..].iter().enumerate() {
        let expected = played(0, 20 * FRAMES + tail + frame);
        assert_eq!(sample.to_bits(), expected.to_bits(), "{frame}");
    }
    assert!(after.channel(0)[tail..].iter().all(|sample| *sample == 0.0));
}

/// A limiter (72 frames of latency) on a 5.1 bus delays every channel by
/// its latency once, and a channel's direct output in the same alignment
/// group arrives at the same frame as the bus.
#[test]
fn a_surround_bus_with_latency_stays_aligned_with_a_direct_output() {
    let (mut show, channel, _) = show(Width::Mono, BusFormat::Surround51);
    show.channels[0].position.azimuth = -110.0;
    let limiter = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Stereo);
    show.buses[0].inserts[0] = Some(limiter.id);
    show.fx.push(limiter);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel,
            tap: DirectTap::PostFader,
        },
        output: IoChannel(12),
        group: None,
    });
    let impulse = 2 * FRAMES + 10;
    let out = render(show, 2, 8, |side, frame| {
        if side == 0 && frame == impulse {
            0.25
        } else {
            0.0
        }
    });
    let arrival = |k: usize| out.channel(k).iter().position(|sample| *sample != 0.0);
    let direct = arrival(12).expect("the direct output plays");
    assert_eq!(arrival(index(BusFormat::Surround51, "Ls")), Some(direct));
    assert!(
        direct >= impulse + FRAMES + 72,
        "the limiter's latency is compensated: {direct}"
    );
}

/// The admitted cost of a 7.1.4 show is not optimistic: on this machine
/// its median measured block time in the offline engine (one worker) is
/// under the schedule bound that admission computes from a calibration.
#[test]
fn a_surround_show_runs_within_its_admitted_cost() {
    let rate = SampleRate::Hz48000;
    let block = BlockFrames::new(BLOCK).unwrap();
    let pool = PoolConfig {
        workers: NonZeroU16::new(1).unwrap(),
        realtime: None,
    };
    let model = calibrate(rate, block, pool).unwrap();
    let format = BusFormat::Surround714;
    let (mut show, _, bus) = show(Width::Stereo, format);
    for k in 0..6 {
        let id = ChannelId::generate();
        let mut ch = Channel::new(id, "Ch", Width::Mono);
        let mut send = BusSend::new(bus, Tap::PreFader);
        send.position.azimuth = -150.0 + 50.0 * f32::from(u8::try_from(k).unwrap());
        send.position.elevation = 20.0;
        send.position.divergence = 30.0;
        send.lfe_db = -12.0;
        ch.sends.push(send);
        show.channels.push(ch);
        show.patch.inputs.push(InputPatch {
            channel: id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
    }
    for kind in [FxKind::Compressor, FxKind::Eq4] {
        let fx = FxInstance::new(FxId::generate(), kind, Width::Stereo);
        let free = show.buses[0]
            .inserts
            .iter()
            .position(Option::is_none)
            .unwrap();
        show.buses[0].inserts[free] = Some(fx.id);
        show.fx.push(fx);
    }
    let stereo = BusId::generate();
    show.buses[0]
        .sends
        .push(BusSend::new(stereo, Tap::PostFader));
    show.buses.push(Bus::new(
        stereo,
        BusPreset::Group,
        BusFormat::Stereo,
        BusProfile::In32,
    ));
    show.buses[0].solo = Solo::Afl;
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(12),
        group: None,
    });
    show.validate().unwrap();
    let plan = PlanConfig {
        rate,
        block,
        io: IoChannels {
            inputs: 2,
            outputs: OUTPUTS,
        },
    };
    let layout = Layout::new(&show, plan, FxKinds::default());
    let policy = Policy {
        pool: NonZeroU16::new(1).unwrap(),
        workers: WorkerChoice::All,
        budget: BudgetPercent::new(100).unwrap(),
    };
    // A debug build may not fit one block: then the bound is the
    // budget reason's need, the same schedule bound.
    let costs = layout.costs();
    let bound = match admit(&show, costs, &model, &plan, plan.io, &policy, false) {
        Ok(admission) => admission.bound_ns,
        Err(reasons) => {
            (reasons.iter())
                .find(|reason| reason.limit == Limit::DspBudget)
                .expect("only the budget can refuse it")
                .needed
        }
    };
    let mut offline = Offline::new(show, config(1)).unwrap();
    let input_block: Vec<Vec<f32>> = (0..2)
        .map(|side| (0..FRAMES).map(|frame| input(side, frame)).collect())
        .collect();
    let inputs: Vec<&[f32]> = input_block.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0; FRAMES]; usize::from(OUTPUTS)];
    let mut times = Vec::new();
    for round in 0..600 {
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let start = Instant::now();
        offline.render_block(&inputs, &mut outputs);
        if round >= 100 {
            times.push(start.elapsed());
        }
    }
    times.sort_unstable();
    let median = u64::try_from(times[times.len() / 2].as_nanos()).unwrap();
    eprintln!("measured {median} ns per block, admitted {bound} ns");
    assert!(
        median <= bound,
        "measured {median} ns per block, admitted {bound} ns"
    );
}

/// Finding: the admitted cost of a busy 7.1.4 show holds while every
/// position moves. Sixteen stereo channels send post-fader with follow pan
/// to a 7.1.4 bus (divergence 50 %, centre share 50 %, elevation 15°);
/// before each block the azimuth of every channel and of every send gets a
/// new target, so both panners of each send ramp on every frame. On this
/// machine the median measured block time in the offline engine (one
/// worker) is under the schedule bound that admission computes from a
/// calibration.
#[test]
fn moving_surround_panners_run_within_their_admitted_cost() {
    let rate = SampleRate::Hz48000;
    let block = BlockFrames::new(BLOCK).unwrap();
    let pool = PoolConfig {
        workers: NonZeroU16::new(1).unwrap(),
        realtime: None,
    };
    let model = calibrate(rate, block, pool).unwrap();
    let (mut show, first, bus) = show(Width::Stereo, BusFormat::Surround714);
    let busy = Position {
        azimuth: 0.0,
        elevation: 15.0,
        divergence: 50.0,
        centre: 50.0,
        spread: 30.0,
    };
    let mut channels = vec![first];
    for _ in 1..16 {
        let id = ChannelId::generate();
        let mut ch = Channel::new(id, "Ch", Width::Stereo);
        ch.sends.push(BusSend::new(bus, Tap::PostFader));
        show.channels.push(ch);
        show.patch.inputs.push(InputPatch {
            channel: id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        channels.push(id);
    }
    for ch in &mut show.channels {
        ch.position = busy;
        ch.sends[0].position = busy;
    }
    show.validate().unwrap();
    let plan = PlanConfig {
        rate,
        block,
        io: IoChannels {
            inputs: 2,
            outputs: OUTPUTS,
        },
    };
    let layout = Layout::new(&show, plan, FxKinds::default());
    let policy = Policy {
        pool: NonZeroU16::new(1).unwrap(),
        workers: WorkerChoice::All,
        budget: BudgetPercent::new(100).unwrap(),
    };
    // A debug build may not fit one block: then the bound is the budget
    // reason's need, the same schedule bound.
    let costs = layout.costs();
    let bound = match admit(&show, costs, &model, &plan, plan.io, &policy, false) {
        Ok(admission) => admission.bound_ns,
        Err(reasons) => {
            (reasons.iter())
                .find(|reason| reason.limit == Limit::DspBudget)
                .expect("only the budget can refuse it")
                .needed
        }
    };
    let mut offline = Offline::new(show, config(1)).unwrap();
    let input_block: Vec<Vec<f32>> = (0..2)
        .map(|side| (0..FRAMES).map(|frame| input(side, frame)).collect())
        .collect();
    let inputs: Vec<&[f32]> = input_block.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0; FRAMES]; usize::from(OUTPUTS)];
    let mut times = Vec::new();
    for round in 0..600_u16 {
        // A new target each block: every ramp moves on every frame.
        let azimuth = if round % 2 == 0 { -170.0 } else { 170.0 };
        let sets = (channels.iter())
            .flat_map(|&channel| {
                [
                    ParamRef::Channel(channel, ChannelParam::Azimuth),
                    ParamRef::Send {
                        from: StripRef::Channel(channel),
                        to: bus,
                        param: SendParam::Azimuth,
                    },
                ]
            })
            .map(|target| ParamSet {
                target,
                value: ParamValue::Number(azimuth),
                ramp: None,
            })
            .collect();
        let response = offline.request(Request::Set(sets));
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let start = Instant::now();
        offline.render_block(&inputs, &mut outputs);
        if round >= 100 {
            times.push(start.elapsed());
        }
    }
    times.sort_unstable();
    let median = u64::try_from(times[times.len() / 2].as_nanos()).unwrap();
    eprintln!("measured {median} ns per block, admitted {bound} ns");
    assert!(
        median <= bound,
        "measured {median} ns per block, admitted {bound} ns"
    );
}
