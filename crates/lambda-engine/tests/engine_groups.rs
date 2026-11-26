//! Offline renders of DCA groups, mute groups and the monitor section of
//! the cue bus (`spec/dsp/base.md`, "DCA groups and mute groups" and
//! "Engine signal widths").

#![allow(clippy::float_cmp, reason = "the expected samples are exact")]

use std::num::NonZeroU16;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ClockSource,
    CueId, CueParam, Dca, DcaId, Edit, GroupRef, InputPatch, IoChannel, MuteGroup, MuteGroupId,
    OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, Show, ShowId, Solo, SoloMode,
    SourceSide, StripRef, Tap,
};
use lambda_protocol::{Request, Response, Transaction};

const BLOCK: u16 = 64;
/// The frames of the 5 ms mute ramp and the 10 ms gain ramp at 48 kHz.
const MUTE_RAMP: usize = 240;
const GAIN_RAMP: usize = 480;

fn new_show() -> Show {
    Show::new(
        ShowId::generate(),
        "groups",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    )
}

/// Adds a channel on `input` (and the next input if stereo).
fn add_channel(show: &mut Show, width: Width, input: u16) -> ChannelId {
    let id = ChannelId::generate();
    show.channels.push(Channel::new(id, "ch", width));
    show.patch.inputs.push(InputPatch {
        channel: id,
        side: SourceSide::A,
        input: IoChannel(input),
    });
    id
}

/// Adds a bus on `output` (and the next output if stereo).
fn add_bus(show: &mut Show, width: Width, output: u16) -> BusId {
    let id = BusId::generate();
    show.buses
        .push(Bus::new(id, BusPreset::Aux, width, BusProfile::In32));
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(id),
        output: IoChannel(output),
        group: None,
    });
    id
}

/// Patches the cue bus to `output` and the next output.
fn patch_cue(show: &mut Show, output: u16) {
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(output),
        group: None,
    });
}

fn add_dca(show: &mut Show, members: &[StripRef], fader_db: f32) -> DcaId {
    let mut dca = Dca::new(DcaId::generate(), "DCA");
    dca.members = members.to_vec();
    dca.fader_db = fader_db;
    let id = dca.id;
    show.dcas.push(dca);
    id
}

fn offline(show: &Show, inputs: u16, outputs: u16, workers: u16) -> Offline {
    show.validate().expect("a valid show");
    let config = OfflineConfig {
        fx: lambda_engine::FxKinds::default(),
        block: BlockFrames::new(BLOCK).expect("a valid block size"),
        io: IoChannels { inputs, outputs },
        workers: NonZeroU16::new(workers).expect("at least one worker"),
    };
    Offline::new(show.clone(), config).expect("the show starts")
}

fn set(engine: &mut Offline, target: ParamRef, value: ParamValue) {
    let response = engine.request(Request::Set(vec![ParamSet {
        target,
        value,
        ramp: None,
    }]));
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
}

fn transact(engine: &mut Offline, edits: Vec<Edit>) {
    let base = engine.control().revision();
    let response = engine.request(Request::Transaction(Transaction { base, edits }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
}

/// A test signal that changes every frame, so a gain difference shows.
fn ramp_input(channels: u16, frames: usize) -> Planar {
    let mut input = Planar::new(usize::from(channels), frames);
    for (index, side) in input.iter_mut().enumerate() {
        for (frame, sample) in (0u16..).zip(side.iter_mut()) {
            let index = u16::try_from(index).expect("few channels");
            *sample = f32::from((frame + 7 * index) % 97) / 128.0 - 0.375;
        }
    }
    input
}

fn constant(channels: u16, frames: usize, level: f32) -> Planar {
    let mut input = Planar::new(usize::from(channels), frames);
    input.fill(level);
    input
}

fn bits(planar: &Planar) -> Vec<Vec<u32>> {
    planar
        .iter()
        .map(|side| side.iter().map(|s| s.to_bits()).collect())
        .collect()
}

/// The settled linear gain of `db`, as the gain stage computes it.
#[allow(clippy::cast_possible_truncation, reason = "gains are f32")]
fn gain(db: f32) -> f32 {
    10.0_f64.powf(f64::from(db) / 20.0) as f32
}

/// Ten mono channels (two layer-0 batches) to a stereo main bus at
/// output 0 and 1, the channels at different faders and pans.
fn mix_show() -> (Show, Vec<ChannelId>, BusId) {
    let mut show = new_show();
    let main = add_bus(&mut show, Width::Stereo, 0);
    let channels: Vec<ChannelId> = (0..10)
        .map(|input| add_channel(&mut show, Width::Mono, input))
        .collect();
    for (index, channel) in (0u8..).zip(&mut show.channels) {
        channel.fader_db = -f32::from(index);
        channel.pan = f32::from(index) * 20.0 - 90.0;
        channel.sends.push(BusSend::new(main, Tap::PostFader));
    }
    (show, channels, main)
}

/// One DCA at -10 dB gives the samples of the member's own fader 10 dB
/// lower, also when it moves, when a strip joins it by an edit, and with
/// 1, 2 and 8 workers. A strip in two DCAs gets both gains.
#[test]
fn a_dca_is_bit_identical_to_the_members_own_fader() {
    let (plain, channels, _) = mix_show();
    let members = [
        StripRef::Channel(channels[3]),
        StripRef::Channel(channels[9]),
    ];
    let mut both = plain.clone();
    let dca = add_dca(&mut both, &members, -10.0);
    let mut lowered = plain.clone();
    for index in [3, 9] {
        lowered.channels[index].fader_db -= 10.0;
    }
    // Channel 4 in two DCAs: -6 and -4 add up to -10.
    let mut two = plain.clone();
    add_dca(&mut two, &[StripRef::Channel(channels[4])], -6.0);
    add_dca(&mut two, &[StripRef::Channel(channels[4])], -4.0);
    let mut two_lowered = plain.clone();
    two_lowered.channels[4].fader_db -= 10.0;

    let input = ramp_input(10, 1024);
    let render = |show: &Show, workers| offline(show, 10, 2, workers).render(&input);
    let expected = bits(&render(&lowered, 1));
    assert_ne!(
        expected,
        bits(&render(&plain, 1)),
        "the DCA must change the mix"
    );
    for workers in [1, 2, 8] {
        assert_eq!(bits(&render(&both, workers)), expected, "{workers} workers");
    }
    assert_eq!(
        bits(&render(&two, 1)),
        bits(&render(&two_lowered, 1)),
        "two DCAs: one sum"
    );

    // A move of the DCA fader and a member edit, against the same moves
    // of the members' own faders.
    let mut group_engine = offline(&both, 10, 2, 2);
    let mut fader_engine = offline(&lowered, 10, 2, 2);
    group_engine.render(&input);
    fader_engine.render(&input);
    set(
        &mut group_engine,
        ParamRef::DcaFader(dca),
        ParamValue::Number(-4.0),
    );
    for index in [3, 9] {
        let fader = ParamRef::Channel(channels[index], ChannelParam::Fader);
        let own = plain.channels[index].fader_db - 4.0;
        set(&mut fader_engine, fader, ParamValue::Number(own));
    }
    assert_eq!(
        bits(&group_engine.render(&input)),
        bits(&fader_engine.render(&input))
    );
    transact(
        &mut group_engine,
        vec![Edit::SetMember {
            group: GroupRef::Dca(dca),
            strip: StripRef::Channel(channels[0]),
            member: true,
        }],
    );
    let fader = ParamRef::Channel(channels[0], ChannelParam::Fader);
    set(&mut fader_engine, fader, ParamValue::Number(-4.0));
    assert_eq!(
        bits(&group_engine.render(&input)),
        bits(&fader_engine.render(&input)),
        "a member edit is a fader ramp"
    );
}

/// A DCA fader move ramps the member's gain over 10 ms with no step: a
/// constant input falls monotonically, by at most an even share of the
/// gain change per frame.
#[test]
fn a_dca_fader_move_has_no_step() {
    let mut show = new_show();
    let aux = add_bus(&mut show, Width::Mono, 0);
    let channel = add_channel(&mut show, Width::Mono, 0);
    show.channels[0]
        .sends
        .push(BusSend::new(aux, Tap::PostFader));
    let dca = add_dca(&mut show, &[StripRef::Channel(channel)], 0.0);
    let mut engine = offline(&show, 1, 1, 1);
    let input = constant(1, 1024, 0.5);
    engine.render(&input);
    set(
        &mut engine,
        ParamRef::DcaFader(dca),
        ParamValue::Number(-20.0),
    );
    let out = engine.render(&input);
    let start = usize::from(BLOCK);
    let ramp = &out.channel(0)[start - 1..=start + GAIN_RAMP];
    // An even share of the change over the 480 frames, and rounding.
    let limit = (0.5 - 0.5 * gain(-20.0)) / 480.0 * 1.001;
    assert!(
        ramp.windows(2)
            .all(|w| w[1] <= w[0] && w[0] - w[1] <= limit)
    );
    assert_eq!(*ramp.last().expect("frames"), 0.5 * gain(-20.0));
}

/// A DCA mute and a mute group stop the member's post-fader and pre-fader
/// sends with the 5 ms ramp, and its PFL still plays on the cue bus.
#[test]
fn group_mutes_stop_every_send_but_not_pfl() {
    for kind in ["dca", "mute group"] {
        let mut show = new_show();
        let main = add_bus(&mut show, Width::Mono, 0);
        let aux = add_bus(&mut show, Width::Mono, 1);
        patch_cue(&mut show, 2);
        let channel = add_channel(&mut show, Width::Mono, 0);
        show.channels[0].sends = vec![
            BusSend::new(main, Tap::PostFader),
            BusSend::new(aux, Tap::PreFader),
        ];
        show.channels[0].solo = Solo::Pfl;
        let member = StripRef::Channel(channel);
        let target = if kind == "dca" {
            ParamRef::DcaMute(add_dca(&mut show, &[member], 0.0))
        } else {
            let mut group = MuteGroup::new(MuteGroupId::generate(), "Band");
            group.members.push(member);
            let id = group.id;
            show.mute_groups.push(group);
            ParamRef::MuteGroup(id)
        };
        let mut engine = offline(&show, 1, 4, 1);
        let input = constant(1, 2048, 0.5);
        engine.render(&input);
        set(&mut engine, target, ParamValue::Switch(true));
        let out = engine.render(&input);
        let start = usize::from(BLOCK);
        for (output, what) in [(0, "post-fader"), (1, "pre-fader")] {
            let side = out.channel(output);
            assert!(side[..start].iter().all(|s| *s == 0.5), "{kind} {what}");
            assert!(
                side[start..start + MUTE_RAMP]
                    .windows(2)
                    .all(|w| w[1] < w[0])
            );
            assert!(
                side[start + MUTE_RAMP - 1..]
                    .iter()
                    .all(|s| s.to_bits() == 0),
                "{kind}: the {what} send is silent after the ramp"
            );
        }
        for side in [out.channel(2), out.channel(3)] {
            assert!(side.iter().all(|s| *s == 0.5), "{kind}: PFL still plays");
        }
        let muted = engine.control().show().acting_mute(member);
        assert!(muted && !engine.control().show().channels[0].mute);
    }
}

/// Exclusive solo turns the other solos off in the same commit, for any
/// sender; additive solos add up. Clear solo turns every solo off in one
/// commit, and commits nothing when no strip is soloed.
#[test]
fn solo_rules_and_clear_solo_commit_once() {
    let mut show = new_show();
    patch_cue(&mut show, 0);
    let ids: Vec<ChannelId> = (0..3)
        .map(|input| add_channel(&mut show, Width::Mono, input))
        .collect();
    let solo = |id: ChannelId, solo| ParamSet {
        target: ParamRef::Solo(StripRef::Channel(id)),
        value: ParamValue::Solo(solo),
        ramp: None,
    };
    let mut engine = offline(&show, 3, 2, 1);
    let solos = |engine: &Offline| -> Vec<Solo> {
        engine
            .control()
            .show()
            .channels
            .iter()
            .map(|ch| ch.solo)
            .collect()
    };
    for id in &ids[..2] {
        engine.request(Request::Set(vec![solo(*id, Solo::Pfl)]));
    }
    assert_eq!(
        solos(&engine),
        [Solo::Pfl, Solo::Pfl, Solo::Off],
        "additive"
    );
    transact(
        &mut engine,
        vec![Edit::SetSoloMode(
            SoloMode::Exclusive,
            lambda_model::CueId::A,
        )],
    );
    let revision = engine.control().revision();
    engine.request(Request::Set(vec![solo(ids[2], Solo::Afl)]));
    assert_eq!(solos(&engine), [Solo::Off, Solo::Off, Solo::Afl]);
    assert_eq!(engine.control().revision().0, revision.0 + 1, "one commit");

    transact(
        &mut engine,
        vec![Edit::SetSoloMode(
            SoloMode::Additive,
            lambda_model::CueId::A,
        )],
    );
    engine.request(Request::Set(vec![solo(ids[0], Solo::Pfl)]));
    let revision = engine.control().revision();
    let response = engine.request(Request::ClearSolo);
    assert_eq!(
        response,
        Response::Committed(lambda_protocol::Revision(revision.0 + 1))
    );
    assert_eq!(solos(&engine), [Solo::Off; 3]);
    let response = engine.request(Request::ClearSolo);
    assert_eq!(
        response,
        Response::Committed(lambda_protocol::Revision(revision.0 + 1))
    );
}

/// The PFL trim lowers a PFL source and not an AFL source; mono gives both
/// sides the mean; dim lowers the cue bus after the level. Each settles at
/// the gain of its rule.
#[test]
fn pfl_trim_mono_and_dim_give_their_levels() {
    let mut show = new_show();
    patch_cue(&mut show, 0);
    add_channel(&mut show, Width::Mono, 0);
    add_channel(&mut show, Width::Stereo, 1);
    show.channels[0].solo = Solo::Pfl;
    show.channels[1].solo = Solo::Afl;
    let mut engine = offline(&show, 3, 2, 1);
    // Input 0: the PFL channel; inputs 1 and 2: the AFL channel, left only.
    let mut input = Planar::new(3, 4096);
    input.channel_mut(0).fill(0.5);
    input.channel_mut(1).fill(0.25);
    let settled = 2048;
    let sides = |out: &Planar| [out.channel(0)[settled], out.channel(1)[settled]];
    assert_eq!(sides(&engine.render(&input)), [0.75, 0.5]);

    set(
        &mut engine,
        ParamRef::Cue(CueParam::PflTrim),
        ParamValue::Number(-6.0),
    );
    let trimmed = 0.5 * gain(-6.0);
    assert_eq!(sides(&engine.render(&input)), [trimmed + 0.25, trimmed]);

    set(
        &mut engine,
        ParamRef::Cue(CueParam::Mono),
        ParamValue::Switch(true),
    );
    let mean = 0.5 * (trimmed + 0.25) + 0.5 * trimmed;
    assert_eq!(sides(&engine.render(&input)), [mean, mean]);

    set(
        &mut engine,
        ParamRef::Cue(CueParam::Dim),
        ParamValue::Switch(true),
    );
    let dimmed = mean * gain(-20.0);
    assert_eq!(sides(&engine.render(&input)), [dimmed, dimmed]);
    set(
        &mut engine,
        ParamRef::Cue(CueParam::DimLevel),
        ParamValue::Number(-40.0),
    );
    let deeper = mean * gain(-40.0);
    assert_eq!(sides(&engine.render(&input)), [deeper, deeper]);
}
