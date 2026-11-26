//! Click-free structure changes in a running engine (architecture section
//! 5, "Recompile"; `spec/dsp/base.md`, "Insert bypass" and "Structure
//! changes"). Sines play through the show while one or more edits happen.
//! Each case checks three things:
//!
//! - No step: on every output, no step from one sample to the next is
//!   larger than the signal's own largest step around the edit plus
//!   [`MARGIN`]. A hard switch breaks that bound on these edits.
//! - Back at level: after the case's settle time, every output plays what a
//!   new engine with the edited show plays, within [`LEVEL`]. So a fade
//!   that never comes back up, or a path at the wrong delay, fails.
//! - The same render, bit for bit, for 1, 2 and 8 workers.

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::control::ClientId;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    AlignmentGroup, AlignmentGroupId, Bus, BusId, BusPreset, BusProfile, BusSend, Channel,
    ChannelId, ClockSource, CueId, CueSource, DirectTap, Edit, FxId, FxInstance, InputPatch,
    InsertSlot, IoChannel, KeySource, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue,
    PreFaderPoint, SendParam, Show, ShowId, SourceSide, StripRef, Tap,
};
use lambda_protocol::{Request, Response, Revision, Subscribe, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
/// Blocks before the first edit; the reverb has filled for 50 ms.
const BEFORE: usize = 40;
/// Blocks from the first edit until every hold, fade and crossfade of the
/// cases of [`show`] is over.
const SETTLE: usize = 30;
/// Blocks of each window that measures the signal's own step, and of the
/// window that is compared with a new engine.
const WINDOW: usize = 10;
/// Blocks after the settle time before the compared window: the reverb's
/// memory of the dip decays (200 ms decay): 160 ms.
const TAIL: usize = 120;
/// What a fade or crossfade may add to the signal's own step. The strip
/// fade adds at most 0.5 / 240 per frame and the bypass crossfade
/// |wet − dry| / 480; a hard switch on these edits steps by 0.15 or more.
const MARGIN: f32 = 0.005;
/// The largest difference from a new engine after the settle time. A
/// reverb that carried its tail over the edit differs a little; a silent
/// path or a path one limiter late differs by 0.2 or more.
const LEVEL: f32 = 0.02;
/// The client that listens to a key.
const LISTENER: ClientId = ClientId(1);

/// Input 0 plays a 0.5 sine at 220 Hz, input 1 a 0.3 sine at 330 Hz.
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

/// A show to edit, its output count, and the instance whose key a client
/// listens to.
struct Fixture {
    show: Show,
    outputs: u16,
    listen: Option<FxId>,
}

/// An edit at a block after [`BEFORE`].
type Schedule = [(usize, Request)];

fn config(workers: u16, outputs: u16) -> OfflineConfig {
    OfflineConfig {
        block: BlockFrames::new(BLOCK).unwrap(),
        io: IoChannels { inputs: 2, outputs },
        workers: NonZeroU16::new(workers).unwrap(),
        fx: FxKinds::default(),
    }
}

/// An engine of `fixture` with its listen subscription.
fn engine(fixture: &Fixture, show: Show, workers: u16) -> Offline {
    let mut offline = Offline::new(show, config(workers, fixture.outputs)).unwrap();
    if let Some(fx) = fixture.listen {
        let response = offline.client(
            LISTENER,
            Request::Subscribe(Subscribe {
                listen: Some(fx),
                ..Subscribe::default()
            }),
        );
        assert!(matches!(response, Response::Subscribed(_)), "{response:?}");
    }
    offline
}

/// Renders `blocks` blocks of [`input`] from `frame` into `whole`.
fn render(offline: &mut Offline, whole: &mut Planar, frame: usize, blocks: usize) {
    let mut planar = Planar::new(2, blocks * FRAMES);
    for side in 0..2 {
        for (i, sample) in planar.channel_mut(side).iter_mut().enumerate() {
            *sample = input(side, frame + i);
        }
    }
    let output = offline.render(&planar);
    for side in 0..output.channels() {
        whole.channel_mut(side)[frame..frame + output.frames()]
            .copy_from_slice(output.channel(side));
    }
}

/// Renders `fixture` with `workers` for [`BEFORE`] blocks, then on with
/// each edit of `schedule` at its block, until `settle` + [`TAIL`] +
/// [`WINDOW`] blocks after the first edit. Returns every output from the start, and
/// the engine.
fn run(fixture: &Fixture, schedule: &Schedule, settle: usize, workers: u16) -> (Planar, Offline) {
    let mut offline = engine(fixture, fixture.show.clone(), workers);
    let total = BEFORE + settle + TAIL + WINDOW;
    let mut whole = Planar::new(usize::from(fixture.outputs), total * FRAMES);
    let mut block = 0;
    for (at, edit) in schedule {
        render(
            &mut offline,
            &mut whole,
            block * FRAMES,
            BEFORE + at - block,
        );
        block = BEFORE + at;
        let edit = match edit {
            Request::Transaction(transaction) => Request::Transaction(Transaction {
                base: offline.control().revision(),
                edits: transaction.edits.clone(),
            }),
            other => other.clone(),
        };
        let response = offline.request(edit);
        assert!(
            matches!(response, Response::Accepted(_) | Response::Committed(_)),
            "{response:?}"
        );
    }
    render(&mut offline, &mut whole, block * FRAMES, total - block);
    (whole, offline)
}

/// The largest step between neighbour samples of `samples`.
fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// The peak of `samples`.
fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// Runs `schedule` on `fixture` for 1, 2 and 8 workers and checks that:
/// the renders are the same bit for bit; no output steps above its own
/// step plus [`MARGIN`] from two blocks before the first edit until
/// `settle` blocks after it; and in the last [`WINDOW`] blocks every output
/// plays what a new engine with the edited show plays, within [`LEVEL`].
/// Returns the render and the engine.
fn check(what: &str, fixture: &Fixture, schedule: &Schedule, settle: usize) -> (Planar, Offline) {
    let mut runs: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|workers| run(fixture, schedule, settle, workers))
        .collect();
    let outputs = usize::from(fixture.outputs);
    for (render, _) in &runs[1..] {
        for side in 0..outputs {
            let same = (render.channel(side).iter().zip(runs[0].0.channel(side)))
                .all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(
                same,
                "{what}: output {side} is the same for 1, 2 and 8 workers"
            );
        }
    }
    let (render, offline) = runs.swap_remove(0);
    let edit = BEFORE * FRAMES;
    let settled = edit + settle * FRAMES;
    for output in 0..outputs {
        let samples = render.channel(output);
        let own = largest_step(&samples[edit - (WINDOW + 2) * FRAMES..edit - 2 * FRAMES])
            .max(largest_step(&samples[settled..]));
        let step = largest_step(&samples[edit - 2 * FRAMES..settled]);
        assert!(
            step <= own + MARGIN,
            "{what}: output {output} steps by {step}, its own step is {own}"
        );
    }

    // A new engine with the edited show, on the same input.
    let mut fresh = engine(fixture, offline.control().show().clone(), 1);
    let mut reference = Planar::new(outputs, render.frames());
    render_all(&mut fresh, &mut reference);
    let compared = render.frames() - WINDOW * FRAMES;
    for output in 0..outputs {
        let got = &render.channel(output)[compared..];
        let want = &reference.channel(output)[compared..];
        let differ = (got.iter().zip(want)).fold(0.0, |most: f32, (a, b)| most.max((a - b).abs()));
        assert!(
            differ <= LEVEL,
            "{what}: output {output} is back at its level and shape: it differs by {differ} \
             (peak {}, a new engine's peak {})",
            peak(got),
            peak(want),
        );
    }
    (render, offline)
}

/// Renders all of `whole` from frame 0.
fn render_all(offline: &mut Offline, whole: &mut Planar) {
    render(offline, whole, 0, whole.frames() / FRAMES);
}

/// A transaction of `edits`; [`run`] sets its base.
fn transaction(edits: Vec<Edit>) -> Request {
    Request::Transaction(Transaction {
        base: Revision(0),
        edits,
    })
}

/// One edit at the first edit block.
fn at_once(edit: Edit) -> [(usize, Request); 1] {
    [(0, transaction(vec![edit]))]
}

/// The peak of `output` in the [`WINDOW`] blocks before the first edit.
fn peak_before(render: &Planar, output: usize) -> f32 {
    peak(&render.channel(output)[(BEFORE - WINDOW) * FRAMES..BEFORE * FRAMES])
}

/// The peak of `output` in the last [`WINDOW`] blocks.
fn settled_peak(render: &Planar, output: usize) -> f32 {
    let samples = render.channel(output);
    peak(&samples[samples.len() - WINDOW * FRAMES..])
}

fn patch_input(show: &mut Show, channel: ChannelId, input: u16) {
    show.patch.inputs.push(InputPatch {
        channel,
        side: SourceSide::A,
        input: IoChannel(input),
    });
}

fn output(source: OutputSource, n: u16) -> OutputPatch {
    OutputPatch {
        source,
        output: IoChannel(n),
        group: None,
    }
}

/// An instance of `kind` at `width` with `values` set by parameter key.
fn fx(kind: FxKind, width: Width, values: &[(&str, f32)]) -> FxInstance {
    let mut fx = FxInstance::new(FxId::generate(), kind, width);
    for (key, value) in values {
        let desc = kind.params().iter().find(|d| d.key == *key).unwrap();
        fx.params.0.insert(desc.id, *value);
    }
    fx
}

/// The objects of [`show`].
#[derive(Clone, Copy)]
struct Ids {
    ch: ChannelId,
    other: ChannelId,
    main: BusId,
    eq: FxId,
    limiter: FxId,
    reverb: FxId,
}

fn ids() -> Ids {
    Ids {
        ch: ChannelId::generate(),
        other: ChannelId::generate(),
        main: BusId::generate(),
        eq: FxId::generate(),
        limiter: FxId::generate(),
        reverb: FxId::generate(),
    }
}

/// Channel "Ch" (mono, input 0) has an EQ with a +6 dB high shelf at 40 Hz
/// (a shelf boosts from its first frame; a new bell boost builds up), a limiter
/// and a short reverb (200 ms decay) at 50 % mix, and a post-fader send to a stereo main
/// (outputs 0 and 1) and a pre-fader direct output (output 2). Channel
/// "Other" (mono, input 1) sends to main and has a pre-insert direct
/// output (output 3). The EQ and limiter start disabled as `disabled` says.
fn show(ids: Ids, eq_disabled: bool, limiter_disabled: bool) -> Fixture {
    let mut show = Show::new(
        ShowId::generate(),
        "Fades",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut ch = Channel::new(ids.ch, "Ch", Width::Mono);
    ch.sends.push(BusSend::new(ids.main, Tap::PostFader));
    let inserts = [
        (
            ids.eq,
            FxKind::Eq4,
            &[
                ("band2_shape", 2.0),
                ("band2_freq_hz", 40.0),
                ("band2_gain_db", 6.0),
            ][..],
            eq_disabled,
        ),
        (ids.limiter, FxKind::Limiter, &[][..], limiter_disabled),
        (
            ids.reverb,
            FxKind::Reverb,
            &[
                ("mix_percent", 50.0),
                ("decay_ms", 200.0),
                ("size_percent", 50.0),
            ][..],
            false,
        ),
    ];
    for (index, (id, kind, values, disabled)) in inserts.into_iter().enumerate() {
        let mut fx = fx(kind, Width::Mono, values);
        fx.id = id;
        fx.disabled = disabled;
        ch.inserts[index] = Some(id);
        show.fx.push(fx);
    }
    show.channels.push(ch);
    let mut ch = Channel::new(ids.other, "Other", Width::Mono);
    ch.sends.push(BusSend::new(ids.main, Tap::PostFader));
    show.channels.push(ch);
    show.buses.push(Bus::new(
        ids.main,
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In32,
    ));
    patch_input(&mut show, ids.ch, 0);
    patch_input(&mut show, ids.other, 1);
    show.patch.outputs = vec![
        output(OutputSource::Bus(ids.main), 0),
        output(
            OutputSource::Direct {
                channel: ids.ch,
                tap: DirectTap::PreFader,
            },
            2,
        ),
        output(
            OutputSource::Direct {
                channel: ids.other,
                tap: DirectTap::PreInsert,
            },
            3,
        ),
    ];
    show.validate().unwrap();
    Fixture {
        show,
        outputs: 4,
        listen: None,
    }
}

/// Enabling an EQ (no latency) with a boost crosses from dry to wet over
/// 10 ms: the direct output gets louder with no step.
#[test]
fn enabling_an_eq_with_a_boost_crosses_from_dry() {
    let ids = ids();
    let edit = at_once(Edit::SetFxDisabled {
        fx: ids.eq,
        disabled: false,
    });
    let (render, _) = check("enable an EQ", &show(ids, true, true), &edit, SETTLE);
    let before = peak_before(&render, 2);
    assert!(settled_peak(&render, 2) > 1.5 * before, "the EQ boosts");
}

/// Toggling bypass on an EQ with a boost crossfades over 10 ms.
#[test]
fn bypassing_an_eq_with_a_boost_crossfades() {
    let ids = ids();
    let edit = [(
        0,
        Request::Set(vec![ParamSet {
            target: ParamRef::FxBypass(ids.eq),
            value: ParamValue::Switch(true),
            ramp: None,
        }]),
    )];
    check("bypass an EQ", &show(ids, false, true), &edit, SETTLE);
}

/// Enabling a limiter (latency 72 frames) fades the strip down, swaps and
/// fades it up. The limiter is on the longest path, so every other output
/// moves 72 frames later with the 5 ms two-tap crossfade. Main and the
/// direct output play before the edit, and after it the delayed sine at
/// its level.
#[test]
fn enabling_a_limiter_fades_the_strip() {
    let ids = ids();
    let edit = at_once(Edit::SetFxDisabled {
        fx: ids.limiter,
        disabled: false,
    });
    let (render, _) = check("enable a limiter", &show(ids, true, true), &edit, SETTLE);
    for output in [0, 2] {
        assert!(peak_before(&render, output) > 0.2, "output {output} plays");
    }
}

/// Disabling a reverb (no latency) crosses to dry first: the tail fades
/// over 10 ms and is not cut.
#[test]
fn disabling_a_reverb_fades_its_tail() {
    let ids = ids();
    let edit = at_once(Edit::SetFxDisabled {
        fx: ids.reverb,
        disabled: true,
    });
    check("disable a reverb", &show(ids, true, true), &edit, SETTLE);
}

/// A removed channel fades down before it goes: on main and on its direct
/// output.
#[test]
fn a_removed_channel_fades_out() {
    let ids = ids();
    let (render, _) = check(
        "remove a channel",
        &show(ids, true, true),
        &at_once(Edit::RemoveChannel(ids.ch)),
        SETTLE,
    );
    assert!(peak_before(&render, 2) > 0.2);
    assert_eq!(
        settled_peak(&render, 2).to_bits(),
        0,
        "the direct output is gone"
    );
}

/// A limiter added on main, the longest path: main fades down and up, and
/// the direct outputs move to the new latency with the two-tap crossfade.
/// Main plays the limited mix at the new latency.
#[test]
fn a_limiter_on_the_longest_path_fades_main() {
    let ids = ids();
    let edit = at_once(Edit::CreateFx {
        fx: FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Stereo),
        slot: InsertSlot {
            strip: StripRef::Bus(ids.main),
            index: 0,
        },
    });
    let (render, _) = check("a limiter on main", &show(ids, true, true), &edit, SETTLE);
    assert!(peak_before(&render, 0) > 0.2 && settled_peak(&render, 0) > 0.2);
}

/// Moving an insert (`MoveFx`) while audio runs: the reverb moves before
/// the EQ. The strip fades and comes back with the new order.
#[test]
fn moving_an_insert_fades_the_strip() {
    let ids = ids();
    let edit = at_once(Edit::MoveFx {
        fx: ids.reverb,
        slot: InsertSlot {
            strip: StripRef::Channel(ids.ch),
            index: 0,
        },
    });
    let (render, offline) = check("move an insert", &show(ids, false, false), &edit, SETTLE);
    assert_eq!(
        offline.control().show().channels[0].inserts[0],
        Some(ids.reverb)
    );
    assert!(settled_peak(&render, 2) > 0.2);
}

/// Two structural edits on one strip, the second while the first is held:
/// a limiter is enabled, and one block later the reverb is disabled. The
/// second plan waits behind the first; no step, both edits take effect,
/// and the hold ends: the audio side installs the last revision.
#[test]
fn two_edits_back_to_back_on_one_strip() {
    let ids = ids();
    let edits = [
        (
            0,
            transaction(vec![Edit::SetFxDisabled {
                fx: ids.limiter,
                disabled: false,
            }]),
        ),
        (
            1,
            transaction(vec![Edit::SetFxDisabled {
                fx: ids.reverb,
                disabled: true,
            }]),
        ),
    ];
    let (render, offline) = check("two edits", &show(ids, true, true), &edits, SETTLE);
    assert_eq!(
        offline.control().installed_revision(),
        offline.control().revision()
    );
    assert!(settled_peak(&render, 2) > 0.2);
}

/// Removing a send fades the send out before the plan without it installs.
#[test]
fn a_removed_send_fades_out() {
    let ids = ids();
    let edit = at_once(Edit::RemoveSend {
        from: StripRef::Channel(ids.ch),
        to: ids.main,
    });
    let (render, _) = check("remove a send", &show(ids, true, true), &edit, SETTLE);
    assert!(
        settled_peak(&render, 0) < 0.8 * peak_before(&render, 0),
        "main loses the channel"
    );
}

/// Unpatching an output fades it out before the plan without it installs.
#[test]
fn an_unpatched_output_fades_out() {
    let ids = ids();
    let (render, _) = check(
        "unpatch an output",
        &show(ids, true, true),
        &at_once(Edit::UnpatchOutput(IoChannel(2))),
        SETTLE,
    );
    assert!(peak_before(&render, 2) > 0.2);
    assert_eq!(settled_peak(&render, 2).to_bits(), 0);
}

/// A new source on an output: the old source fades out before the plan
/// installs, and the new one fades in.
#[test]
fn a_new_output_source_fades_over() {
    let ids = ids();
    let edit = at_once(Edit::PatchOutput(output(
        OutputSource::Direct {
            channel: ids.other,
            tap: DirectTap::PostFader,
        },
        2,
    )));
    let (render, _) = check("re-source an output", &show(ids, true, true), &edit, SETTLE);
    assert!(peak_before(&render, 2) > 0.2 && settled_peak(&render, 2) > 0.2);
}

/// The objects of [`latency_show`].
struct Late {
    c: ChannelId,
    monitor: BusId,
}

/// Channel A (input 0) has `limiters` limiters (72 frames each) and a
/// pre-fader send to the mono monitor bus (output 0). Channel B (input 1)
/// has eight limiters (576 frames) and a post-fader send there, so the
/// monitor bus arrives at 576 frames whatever its pre-fader point. Channel
/// C (input 1) has no inserts and no send.
fn latency_show(limiters: usize) -> (Fixture, Late) {
    let mut show = Show::new(
        ShowId::generate(),
        "Late",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let monitor = BusId::generate();
    for (name, input, count, tap) in [
        ("A", 0, limiters, Tap::PreFader),
        ("B", 1, 8, Tap::PostFader),
    ] {
        let mut ch = Channel::new(ChannelId::generate(), name, Width::Mono);
        ch.sends.push(BusSend::new(monitor, tap));
        for index in 0..count {
            let limiter = fx(FxKind::Limiter, Width::Mono, &[]);
            ch.inserts[index] = Some(limiter.id);
            show.fx.push(limiter);
        }
        patch_input(&mut show, ch.id, input);
        show.channels.push(ch);
    }
    let c = Channel::new(ChannelId::generate(), "C", Width::Mono);
    patch_input(&mut show, c.id, 1);
    let ids = Late { c: c.id, monitor };
    show.channels.push(c);
    show.buses.push(Bus::new(
        monitor,
        BusPreset::Aux,
        Width::Mono,
        BusProfile::In32,
    ));
    show.patch.outputs = vec![output(OutputSource::Bus(monitor), 0)];
    show.validate().unwrap();
    let fixture = Fixture {
        show,
        outputs: 1,
        listen: None,
    };
    (fixture, ids)
}

/// Blocks for the cases of [`latency_show`]: the 576-frame paths fill
/// twice (the strip and the send's delay), with the fades.
const LATE_SETTLE: usize = 45;

/// Finding: a bus's pre-fader point moves before eight limiters. The send
/// of A now reads A's pre-insert tap through a new 576-frame delay. That
/// tap fades too, so the delay fills with silence and the send fades up
/// from there, with no step when its first sample arrives.
#[test]
fn a_pre_fader_point_before_long_inserts_fills_its_delay_silently() {
    let (fixture, ids) = latency_show(8);
    let edit = at_once(Edit::SetPreFaderPoint {
        bus: ids.monitor,
        point: PreFaderPoint::BeforeInserts,
    });
    let (render, _) = check("pre-fader point, 576 frames", &fixture, &edit, LATE_SETTLE);
    assert!(peak_before(&render, 0) > 0.6, "both channels play");
}

/// The same with one limiter: the send keeps its delay memory and so its
/// state, but changes from the tap after the limiter to the tap before
/// it. The strip fade covers the change of tap.
#[test]
fn a_pre_fader_point_change_with_a_kept_delay_fades() {
    let (fixture, ids) = latency_show(1);
    let edit = at_once(Edit::SetPreFaderPoint {
        bus: ids.monitor,
        point: PreFaderPoint::BeforeInserts,
    });
    check("pre-fader point, 72 frames", &fixture, &edit, LATE_SETTLE);
}

/// A new send whose delay is longer than its 10 ms fade-in (576 frames):
/// it fades in at the input of its delay, so its first sample at the bus
/// does not step.
#[test]
fn a_new_send_with_a_long_delay_fades_in() {
    let (fixture, ids) = latency_show(8);
    let edit = at_once(Edit::AddSend {
        from: StripRef::Channel(ids.c),
        send: BusSend::new(ids.monitor, Tap::PreFader),
    });
    check("a new send, 576 frames", &fixture, &edit, LATE_SETTLE);
}

/// Channel A (input 0) has a limiter (72 frames; with `uncompensated`,
/// compensation off) and a send with `tap` to a mono bus that takes its
/// pre-fader sources before the inserts (output 0). A is the bus's only
/// source, so the bus arrival is 0 with a pre-fader send and 72 frames
/// with a post-fader one. Returns the show and the request that changes
/// the tap to the other one.
fn tap_show(tap: Tap, uncompensated: bool) -> (Fixture, Request) {
    let mut show = Show::new(
        ShowId::generate(),
        "Tap",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let bus = BusId::generate();
    let mut ch = Channel::new(ChannelId::generate(), "A", Width::Mono);
    ch.sends.push(BusSend::new(bus, tap));
    let mut limiter = fx(FxKind::Limiter, Width::Mono, &[]);
    limiter.uncompensated = uncompensated;
    ch.inserts[0] = Some(limiter.id);
    show.fx.push(limiter);
    patch_input(&mut show, ch.id, 0);
    let from = StripRef::Channel(ch.id);
    show.channels.push(ch);
    let mut monitor = Bus::new(bus, BusPreset::Aux, Width::Mono, BusProfile::In32);
    monitor.pre_point = PreFaderPoint::BeforeInserts;
    show.buses.push(monitor);
    show.patch.outputs = vec![output(OutputSource::Bus(bus), 0)];
    show.validate().unwrap();
    let other = match tap {
        Tap::PreFader => Tap::PostFader,
        Tap::PostFader => Tap::PreFader,
    };
    let retap = Request::Set(vec![ParamSet {
        target: ParamRef::Send {
            from,
            to: bus,
            param: SendParam::Tap,
        },
        value: ParamValue::Tap(other),
        ramp: None,
    }]);
    let fixture = Fixture {
        show,
        outputs: 1,
        listen: None,
    };
    (fixture, retap)
}

/// Finding: a send tap change across the inserts while audio runs. The
/// send reads the pre-insert tap before a 72-frame limiter, or the tap
/// after it; both have a delay of one stage, so the delay carries. The
/// strip fades over the change, so the bus never jumps by 72 frames: pre
/// to post and post to pre, and with the limiter's compensation off.
#[test]
fn a_send_tap_change_across_the_inserts_fades() {
    for (tap, uncompensated) in [
        (Tap::PreFader, false),
        (Tap::PostFader, false),
        (Tap::PreFader, true),
    ] {
        let (fixture, retap) = tap_show(tap, uncompensated);
        let what = format!("a {tap:?} send changes its tap (compensation off: {uncompensated})");
        let (render, _) = check(&what, &fixture, &[(0, retap)], SETTLE);
        assert!(peak_before(&render, 0) > 0.4, "{what}: the bus plays");
    }
}

/// Finding: a fade in an automatic group does not touch an output of a
/// fixed group. Channels C (input 0) and D (input 1) each have a
/// post-fader direct output in the default group (outputs 0 and 2) and in
/// a group fixed at 20 ms (outputs 1 and 3: 896 frames of path). Seven
/// limiters on D make its path 504 frames, inside the fixed latency. C's
/// default output goes from 0 to 504 frames of delay, with one more delay
/// stage: it fades on its own, with no step. C's fixed output keeps its
/// delay, so it is bit-identical through the edit.
#[test]
fn a_fade_in_an_automatic_group_leaves_a_fixed_group_alone() {
    let mut show = Show::new(
        ShowId::generate(),
        "Groups",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let fixed = AlignmentGroupId::generate();
    show.patch.groups.push(AlignmentGroup {
        id: fixed,
        name: "Fixed".into(),
        fixed_us: Some(20_000),
    });
    let mut channels = Vec::new();
    for (name, input) in [("C", 0), ("D", 1)] {
        let ch = Channel::new(ChannelId::generate(), name, Width::Mono);
        patch_input(&mut show, ch.id, input);
        for (group, n) in [(None, 2 * input), (Some(fixed), 2 * input + 1)] {
            let source = OutputSource::Direct {
                channel: ch.id,
                tap: DirectTap::PostFader,
            };
            show.patch.outputs.push(OutputPatch {
                group,
                ..output(source, n)
            });
        }
        channels.push(ch.id);
        show.channels.push(ch);
    }
    show.validate().unwrap();
    let fixture = Fixture {
        show,
        outputs: 4,
        listen: None,
    };
    let limiters = (0..7)
        .map(|index| Edit::CreateFx {
            fx: fx(FxKind::Limiter, Width::Mono, &[]),
            slot: InsertSlot {
                strip: StripRef::Channel(channels[1]),
                index,
            },
        })
        .collect();
    let edit = [(0, transaction(limiters))];
    let (render, _) = check(
        "limiters inside a fixed group",
        &fixture,
        &edit,
        LATE_SETTLE,
    );
    let (plain, _) = run(&fixture, &[], LATE_SETTLE, 1);
    let same =
        (render.channel(1).iter().zip(plain.channel(1))).all(|(a, b)| a.to_bits() == b.to_bits());
    assert!(same, "C's output in the fixed group is bit-identical");
    assert_ne!(
        render.channel(0),
        plain.channel(0),
        "C's output in the default group moves to 504 frames"
    );
}

/// The objects of [`listen_show`].
struct Keyed {
    music: ChannelId,
    voice: ChannelId,
    compressor: FxId,
}

/// Music (input 0) has seven limiters (504 frames) and then a fast
/// compressor (threshold −40 dB, ratio 20, release 10 ms); voice
/// (input 1) has none. With `key`, the compressor keys from voice before its
/// inserts. Both send to a stereo main (outputs 0 and 1); the cue bus
/// (outputs 2 and 3) plays main when nothing is soloed. With `listen`, a
/// client listens to the compressor's key.
fn listen_show(key: bool, listen: bool) -> (Fixture, Keyed) {
    let mut show = Show::new(
        ShowId::generate(),
        "Keys",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let main = BusId::generate();
    let mut music = Channel::new(ChannelId::generate(), "Music", Width::Mono);
    let voice = Channel::new(ChannelId::generate(), "Voice", Width::Mono);
    for index in 0..7 {
        let limiter = fx(FxKind::Limiter, Width::Mono, &[]);
        music.inserts[index] = Some(limiter.id);
        show.fx.push(limiter);
    }
    let mut compressor = fx(
        FxKind::Compressor,
        Width::Mono,
        &[
            ("threshold_db", -40.0),
            ("ratio", 20.0),
            ("release_ms", 10.0),
        ],
    );
    if key {
        compressor.key = Some(KeySource {
            strip: StripRef::Channel(voice.id),
            tap: DirectTap::PreInsert,
        });
    }
    music.inserts[7] = Some(compressor.id);
    let ids = Keyed {
        music: music.id,
        voice: voice.id,
        compressor: compressor.id,
    };
    show.fx.push(compressor);
    for mut ch in [music, voice] {
        ch.sends.push(BusSend::new(main, Tap::PostFader));
        show.channels.push(ch);
    }
    patch_input(&mut show, ids.music, 0);
    patch_input(&mut show, ids.voice, 1);
    show.buses.push(Bus::new(
        main,
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In32,
    ));
    show.cue.idle = CueSource::Bus(main);
    show.patch.outputs = vec![
        output(OutputSource::Bus(main), 0),
        output(OutputSource::Cue(CueId::A), 2),
    ];
    show.validate().unwrap();
    let fixture = Fixture {
        show,
        outputs: 4,
        listen: listen.then_some(ids.compressor),
    };
    (fixture, ids)
}

/// Finding: key listen follows the fade of the keyed strip. A client
/// listens to the compressor's key while its channel is removed: the key
/// fades down with the channel, and the cue bus fades back to main after
/// the install, with no step and no cut.
#[test]
fn key_listen_fades_with_its_removed_strip() {
    let (fixture, ids) = listen_show(true, true);
    let (render, _) = check(
        "remove a listened channel",
        &fixture,
        &at_once(Edit::RemoveChannel(ids.music)),
        LATE_SETTLE,
    );
    assert!(peak_before(&render, 2) > 0.05, "the cue bus plays the key");
}

/// Key listen follows the fade of the key strip: the voice is removed while
/// a client listens to the key that it feeds. The key fades with the voice,
/// the music strip fades because its key goes, and both come back with
/// the compressor on its own input.
#[test]
fn key_listen_fades_with_its_removed_key_strip() {
    let (fixture, ids) = listen_show(true, true);
    check(
        "remove a key strip",
        &fixture,
        &at_once(Edit::RemoveChannel(ids.voice)),
        LATE_SETTLE,
    );
}

/// A new key with a delay (504 frames: the music's limiters): the music
/// strip fades and stays down until the key delay is full, so the
/// detector's empty delay is never heard: main never plays louder than the
/// music with its own key or with the voice key.
#[test]
fn a_new_key_waits_for_its_delay() {
    let (fixture, ids) = listen_show(false, false);
    let edit = at_once(Edit::SetKey {
        fx: ids.compressor,
        key: Some(KeySource {
            strip: StripRef::Channel(ids.voice),
            tap: DirectTap::PreInsert,
        }),
    });
    let (render, _) = check("a new key", &fixture, &edit, LATE_SETTLE);
    let loudest = peak_before(&render, 0).max(settled_peak(&render, 0));
    let during = peak(&render.channel(0)[BEFORE * FRAMES..(BEFORE + LATE_SETTLE) * FRAMES]);
    assert!(
        during <= loudest * 1.02,
        "main swells to {during} over {loudest} while the key delay fills"
    );
}

/// The installed revision: the control side commits an edit at once, but
/// a plan with a strip fade installs one hold later. Until then the
/// installed revision is the one before; then it is the edit's.
#[test]
fn the_installed_revision_follows_the_held_install() {
    let ids = ids();
    let fixture = show(ids, true, true);
    let mut offline = engine(&fixture, fixture.show.clone(), 1);
    let mut whole = Planar::new(4, 20 * FRAMES);
    render(&mut offline, &mut whole, 0, 2);
    let before = offline.control().revision();
    assert_eq!(offline.control().installed_revision(), before);
    let response = offline.request(Request::Transaction(Transaction {
        base: before,
        edits: vec![Edit::SetFxDisabled {
            fx: ids.limiter,
            disabled: false,
        }],
    }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    let edit = offline.control().revision();
    assert!(edit > before);
    // The strip fades for 5 ms (240 frames, four blocks of 64).
    for block in 2..6 {
        render(&mut offline, &mut whole, block * FRAMES, 1);
        assert_eq!(
            offline.control().installed_revision(),
            before,
            "held at block {block}"
        );
    }
    render(&mut offline, &mut whole, 6 * FRAMES, 2);
    assert_eq!(offline.control().installed_revision(), edit);

    // A parameter set commits with no new plan: installed at once.
    let response = offline.request(Request::Set(vec![ParamSet {
        target: ParamRef::FxBypass(ids.reverb),
        value: ParamValue::Switch(true),
        ramp: None,
    }]));
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    assert_eq!(
        offline.control().installed_revision(),
        offline.control().revision()
    );
}
