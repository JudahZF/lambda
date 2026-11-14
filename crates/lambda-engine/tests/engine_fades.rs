//! Click-free structure changes in a running engine (architecture section
//! 5, "Recompile"; `spec/dsp/base.md`, "Insert bypass" and "Structure
//! changes"). A sine plays through a channel while one edit happens. On
//! every output, no step from one sample to the next is larger than the
//! signal's own largest step around the edit plus [`MARGIN`]. A hard switch
//! breaks that bound on these edits. Each render is bit-identical for 1, 2
//! and 8 workers.

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, DirectTap, Edit,
    FxId, FxInstance, InputPatch, InsertSlot, IoChannel, OutputPatch, OutputSource, ParamRef,
    ParamSet, ParamValue, Show, ShowId, SourceSide, StripRef, Tap,
};
use lambda_protocol::{Request, Response, Revision, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
/// Blocks before the edit; the reverb has filled for 50 ms.
const BEFORE: usize = 40;
/// Blocks from the edit until every hold, fade and crossfade is over.
const SETTLE: usize = 30;
/// Blocks of each window that measures the signal's own step.
const WINDOW: usize = 10;
/// What a fade or crossfade may add to the signal's own step. The strip
/// fade adds at most 0.5 / 240 per frame and the bypass crossfade
/// |wet − dry| / 480; a hard switch on these edits steps by 0.15 or more.
const MARGIN: f32 = 0.005;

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

/// The objects of [`show`].
#[derive(Clone, Copy)]
struct Ids {
    ch: ChannelId,
    main: BusId,
    eq: FxId,
    limiter: FxId,
    reverb: FxId,
}

/// Channel "Ch" (mono, input 0) has an EQ with a +6 dB high shelf at 40 Hz
/// (a shelf boosts from its first frame; a new bell boost builds up), a limiter
/// and a reverb at 50 % mix, and a post-fader send to a stereo main
/// (outputs 0 and 1) and a pre-fader direct output (output 2). Channel
/// "Other" (mono, input 1) sends to main and has a pre-insert direct
/// output (output 3). The EQ and limiter start disabled as `disabled` says.
fn show(ids: Ids, eq_disabled: bool, limiter_disabled: bool) -> Show {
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
            &[("mix_percent", 50.0)][..],
            false,
        ),
    ];
    for (index, (id, kind, values, disabled)) in inserts.into_iter().enumerate() {
        let mut fx = FxInstance::new(id, kind, Width::Mono);
        for (key, value) in values {
            let desc = kind.params().iter().find(|d| d.key == *key).unwrap();
            fx.params.0.insert(desc.id, *value);
        }
        fx.disabled = disabled;
        ch.inserts[index] = Some(id);
        show.fx.push(fx);
    }
    show.channels.push(ch);
    let other = ChannelId::generate();
    let mut ch = Channel::new(other, "Other", Width::Mono);
    ch.sends.push(BusSend::new(ids.main, Tap::PostFader));
    show.channels.push(ch);
    show.buses.push(Bus::new(
        ids.main,
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In32,
    ));
    for (channel, input) in [(ids.ch, 0), (other, 1)] {
        show.patch.inputs.push(InputPatch {
            channel,
            side: SourceSide::A,
            input: IoChannel(input),
        });
    }
    let output = |source, n| OutputPatch {
        source,
        output: IoChannel(n),
        group: None,
    };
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
                channel: other,
                tap: DirectTap::PreInsert,
            },
            3,
        ),
    ];
    show.validate().unwrap();
    show
}

/// Renders `blocks` blocks of [`input`] from `frame`.
fn render(offline: &mut Offline, frame: usize, blocks: usize) -> Planar {
    let mut planar = Planar::new(2, blocks * FRAMES);
    for side in 0..2 {
        for (i, sample) in planar.channel_mut(side).iter_mut().enumerate() {
            *sample = input(side, frame + i);
        }
    }
    offline.render(&planar)
}

/// The largest step between neighbour samples of `samples`.
fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// Renders [`show`] with `workers`, makes `edit` after [`BEFORE`] blocks,
/// and renders on. Returns the four outputs from the start.
fn run(
    ids: Ids,
    eq_disabled: bool,
    limiter_disabled: bool,
    edit: &Request,
    workers: u16,
) -> Planar {
    let config = OfflineConfig {
        block: BlockFrames::new(BLOCK).unwrap(),
        io: IoChannels {
            inputs: 2,
            outputs: 4,
        },
        workers: NonZeroU16::new(workers).unwrap(),
        fx: FxKinds::default(),
    };
    let mut offline = Offline::new(show(ids, eq_disabled, limiter_disabled), config).unwrap();
    let before = render(&mut offline, 0, BEFORE);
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
    let after = render(&mut offline, BEFORE * FRAMES, SETTLE + WINDOW);
    let mut whole = Planar::new(4, before.frames() + after.frames());
    for side in 0..4 {
        let channel = whole.channel_mut(side);
        channel[..before.frames()].copy_from_slice(before.channel(side));
        channel[before.frames()..].copy_from_slice(after.channel(side));
    }
    whole
}

/// The largest step on `output` around the edit, and the signal's own
/// largest step: before the edit and after it settles.
fn steps(render: &Planar, output: usize) -> (f32, f32) {
    let samples = render.channel(output);
    let edit = BEFORE * FRAMES;
    let settled = edit + SETTLE * FRAMES;
    let own = largest_step(&samples[edit - (WINDOW + 2) * FRAMES..edit - 2 * FRAMES])
        .max(largest_step(&samples[settled..]));
    (largest_step(&samples[edit - 2 * FRAMES..settled]), own)
}

/// Runs `edit` for 1, 2 and 8 workers, checks that the renders are the
/// same bit for bit, and that no output steps above its own step plus
/// [`MARGIN`]. Returns the render.
fn check(
    what: &str,
    ids: Ids,
    eq_disabled: bool,
    limiter_disabled: bool,
    edit: &Request,
) -> Planar {
    let renders: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|workers| run(ids, eq_disabled, limiter_disabled, edit, workers))
        .collect();
    for render in &renders[1..] {
        for side in 0..4 {
            let same = (render.channel(side).iter().zip(renders[0].channel(side)))
                .all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(
                same,
                "{what}: output {side} is the same for 1, 2 and 8 workers"
            );
        }
    }
    let render = renders.into_iter().next().unwrap();
    for output in 0..4 {
        let (edit, own) = steps(&render, output);
        assert!(
            edit <= own + MARGIN,
            "{what}: output {output} steps by {edit}, its own step is {own}"
        );
    }
    render
}

fn ids() -> Ids {
    Ids {
        ch: ChannelId::generate(),
        main: BusId::generate(),
        eq: FxId::generate(),
        limiter: FxId::generate(),
        reverb: FxId::generate(),
    }
}

/// A transaction of `edits`; [`run`] sets its base.
fn transaction(edits: Vec<Edit>) -> Request {
    Request::Transaction(Transaction {
        base: Revision(0),
        edits,
    })
}

/// The peak of `output` in the last window.
fn settled_peak(render: &Planar, output: usize) -> f32 {
    let samples = render.channel(output);
    samples[samples.len() - WINDOW * FRAMES..]
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// Enabling an EQ (no latency) with a boost crosses from dry to wet over
/// 10 ms: the direct output gets louder with no step.
#[test]
fn enabling_an_eq_with_a_boost_crosses_from_dry() {
    let ids = ids();
    let edit = transaction(vec![Edit::SetFxDisabled {
        fx: ids.eq,
        disabled: false,
    }]);
    let render = check("enable an EQ", ids, true, true, &edit);
    let before = render.channel(2)[(BEFORE - WINDOW) * FRAMES..BEFORE * FRAMES]
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(settled_peak(&render, 2) > 1.5 * before, "the EQ boosts");
}

/// Toggling bypass on an EQ with a boost crossfades over 10 ms.
#[test]
fn bypassing_an_eq_with_a_boost_crossfades() {
    let ids = ids();
    let edit = Request::Set(vec![ParamSet {
        target: ParamRef::FxBypass(ids.eq),
        value: ParamValue::Switch(true),
        ramp: None,
    }]);
    check("bypass an EQ", ids, false, true, &edit);
}

/// Enabling a limiter (latency 72 frames) fades the strip down, swaps and
/// fades it up. The limiter is on the longest path, so every other output
/// moves 72 frames later with the 5 ms two-tap crossfade.
#[test]
fn enabling_a_limiter_fades_the_strip() {
    let ids = ids();
    let edit = transaction(vec![Edit::SetFxDisabled {
        fx: ids.limiter,
        disabled: false,
    }]);
    check("enable a limiter", ids, true, true, &edit);
}

/// Disabling a reverb (no latency) crosses to dry first: the tail fades
/// over 10 ms and is not cut.
#[test]
fn disabling_a_reverb_fades_its_tail() {
    let ids = ids();
    let edit = transaction(vec![Edit::SetFxDisabled {
        fx: ids.reverb,
        disabled: true,
    }]);
    check("disable a reverb", ids, true, true, &edit);
}

/// A removed channel fades down before it goes: on main and on its direct
/// output.
#[test]
fn a_removed_channel_fades_out() {
    let ids = ids();
    let edit = transaction(vec![Edit::RemoveChannel(ids.ch)]);
    let render = check("remove a channel", ids, true, true, &edit);
    assert_eq!(
        settled_peak(&render, 2).to_bits(),
        0,
        "the direct output is gone"
    );
}

/// A limiter added on main, the longest path: main fades down and up, and
/// the direct outputs move to the new latency with the two-tap crossfade.
#[test]
fn a_limiter_on_the_longest_path_fades_main() {
    let ids = ids();
    let edit = transaction(vec![Edit::CreateFx {
        fx: FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Stereo),
        slot: InsertSlot {
            strip: StripRef::Bus(ids.main),
            index: 0,
        },
    }]);
    check("a limiter on main", ids, true, true, &edit);
}
