//! Offline renders of the strip and send rules of `spec/dsp/base.md`
//! ("Engine signal widths"): what a mute stops and what it does not.

#![allow(clippy::float_cmp, reason = "the expected samples are exact")]

use std::num::NonZeroU16;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ClockSource,
    CueId, InputPatch, IoChannel, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, Show,
    ShowId, Solo, SourceSide, Tap,
};
use lambda_protocol::{Request, Response};

const BLOCK: u16 = 64;

fn new_show() -> Show {
    Show::new(
        ShowId::generate(),
        "strip",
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

fn set(offline: &mut Offline, target: ParamRef, value: ParamValue) {
    let response = offline.request(Request::Set(vec![ParamSet {
        target,
        value,
        ramp: None,
    }]));
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
}

fn constant(channels: u16, frames: usize, level: f32) -> Planar {
    let mut input = Planar::new(usize::from(channels), frames);
    input.fill(level);
    input
}

/// A mute stops a pre-fader send: the aux ramps down over 5 ms (240 frames
/// at 48 kHz) and is then exactly silent. PFL of the muted channel still
/// plays on the cue bus at full level.
#[test]
fn a_mute_silences_a_pre_fader_send_but_not_its_pfl() {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Mono, 0);
    let aux = add_bus(&mut show, Width::Mono, 0);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(1),
        group: None,
    });
    show.channels[0]
        .sends
        .push(BusSend::new(aux, Tap::PreFader));
    show.channels[0].solo = Solo::Pfl;
    let mut engine = offline(&show, 1, 3, 1);
    let input = constant(1, 2048, 0.5);
    let before = engine.render(&input);
    assert!(before.channel(0)[1024..].iter().all(|s| *s == 0.5));
    set(
        &mut engine,
        ParamRef::Channel(channel, ChannelParam::Mute),
        ParamValue::Switch(true),
    );
    let after = engine.render(&input);
    let aux = after.channel(0);
    // The set reaches the audio at the next block, one block of latency later.
    let start = usize::from(BLOCK);
    assert!(aux[..start].iter().all(|s| *s == 0.5));
    assert!(aux[start..start + 240].windows(2).all(|w| w[1] < w[0]));
    assert!(
        aux[start + 239..].iter().all(|s| s.to_bits() == 0),
        "exact silence after the ramp"
    );
    for side in [after.channel(1), after.channel(2)] {
        assert!(side[1024..].iter().all(|s| *s == 0.5), "PFL still plays");
    }
}

/// Follow pan off: a hard-left mono channel arrives centred on a stereo bus
/// through a centred post-fader send, with the mono pan law. On (the
/// default), it arrives through its own pan, left only.
#[test]
fn follow_pan_off_takes_the_post_fader_signal_before_the_pan() {
    let mut show = new_show();
    add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Stereo, 0);
    show.channels[0].pan = -100.0;
    show.channels[0]
        .sends
        .push(BusSend::new(bus, Tap::PostFader));
    let input = constant(1, 512, 0.5);
    let block = usize::from(BLOCK);
    let follow = offline(&show, 1, 2, 1).render(&input);
    assert!(follow.channel(0)[block..].iter().all(|s| *s == 0.5));
    assert!(follow.channel(1).iter().all(|s| *s == 0.0));
    show.buses[0].follow_pan = false;
    let centre = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    let own = offline(&show, 1, 2, 1).render(&input);
    for side in [own.channel(0), own.channel(1)] {
        assert!(
            side[block..].iter().all(|s| *s == centre),
            "{}",
            side[block]
        );
    }
}

/// A stereo channel's mode and width act at its input: in M/S mode the
/// left input is mid and the right is side. A width change ramps, with no
/// step, to both sides at the mean.
#[test]
fn stereo_mode_and_width_act_at_the_channel_input() {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Stereo, 0);
    add_bus(&mut show, Width::Stereo, 0);
    let bus = show.buses[0].id;
    show.channels[0].stereo_mode = lambda_model::StereoMode::MidSide;
    show.channels[0]
        .sends
        .push(BusSend::new(bus, Tap::PostFader));
    let mut input = Planar::new(2, 2048);
    input.channel_mut(0).fill(0.5);
    input.channel_mut(1).fill(-0.25);
    let mut engine = offline(&show, 2, 2, 1);
    let decoded = engine.render(&input);
    assert!(decoded.channel(0)[1024..].iter().all(|s| *s == 0.25));
    assert!(decoded.channel(1)[1024..].iter().all(|s| *s == 0.75));
    set(
        &mut engine,
        ParamRef::Channel(channel, ChannelParam::StereoWidth),
        ParamValue::Number(0.0),
    );
    let narrowed = engine.render(&input);
    let left = narrowed.channel(0);
    assert!(
        left.windows(2).all(|w| (w[1] - w[0]).abs() < 1e-3),
        "no step"
    );
    assert!(narrowed.channel(0)[1500..].iter().all(|s| *s == 0.5));
    assert!(narrowed.channel(1)[1500..].iter().all(|s| *s == 0.5));
}

/// A show that uses every strip input and send rule renders bit-identically
/// with 1, 2 and 8 workers, also while its controls move.
#[test]
fn every_strip_rule_is_bit_identical_for_any_worker_count() {
    use lambda_dsp::{FxKind, ParamId};
    use lambda_model::{BusParam, FxId, FxInstance, PreFaderPoint, StereoMode};

    let mut show = new_show();
    let mono = add_channel(&mut show, Width::Mono, 0);
    let stereo = add_channel(&mut show, Width::Stereo, 1);
    let aux = add_bus(&mut show, Width::Mono, 0);
    let main = add_bus(&mut show, Width::Stereo, 1);
    for (index, kind) in [(0, FxKind::EqBand), (1, FxKind::ToneSaturation)] {
        let id = FxId::generate();
        let width = show.channels[index].width;
        let mut fx = FxInstance::new(id, kind, width);
        fx.params.0.insert(ParamId(3), 6.0);
        show.fx.push(fx);
        show.channels[index].inserts[0] = Some(id);
    }
    show.buses[0].pre_point = PreFaderPoint::BeforeInserts;
    show.buses[0].trim_db = -3.0;
    show.buses[0].delay_ms = 2.5;
    show.buses[1].follow_pan = false;
    show.buses[1].invert = [false, true];
    show.buses[1].delay_ms = 0.5;
    show.channels[0].pan = -60.0;
    show.channels[1].stereo_mode = StereoMode::RightLeft;
    show.channels[1].stereo_width = 60.0;
    for channel in &mut show.channels {
        channel.sends.push(BusSend::new(aux, Tap::PreFader));
        channel.sends.push(BusSend::new(main, Tap::PostFader));
    }
    let mut input = Planar::new(3, 4096);
    let mut state = 0x2545_f491_u32;
    for sample in input.iter_mut().flatten() {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *sample = f32::from(u16::try_from(state >> 16).unwrap_or(0)) / 65_536.0 - 0.5;
    }
    let render = |workers: u16| {
        let mut engine = offline(&show, 3, 3, workers);
        let before = engine.render(&input);
        set(
            &mut engine,
            ParamRef::Channel(mono, ChannelParam::Mute),
            ParamValue::Switch(true),
        );
        set(
            &mut engine,
            ParamRef::Channel(stereo, ChannelParam::StereoMode),
            ParamValue::Number(f32::from(StereoMode::MidSide.code())),
        );
        set(
            &mut engine,
            ParamRef::Bus(aux, BusParam::Delay),
            ParamValue::Number(100.0),
        );
        set(
            &mut engine,
            ParamRef::Bus(main, BusParam::FollowPan),
            ParamValue::Switch(true),
        );
        let after = engine.render(&input);
        [before, after]
            .iter()
            .flat_map(|block| block.iter().flatten().map(|sample| sample.to_bits()))
            .collect::<Vec<_>>()
    };
    let one = render(1);
    assert!(one.iter().any(|bits| f32::from_bits(*bits) != 0.0));
    assert_eq!(render(2), one);
    assert_eq!(render(8), one);
}

/// The PC engine runs a channel alignment of 340 ms and states it in its
/// capabilities. An impulse through a channel at 340 ms reaches the output
/// 16 320 frames (340 ms at 48 kHz) after the declared latency, and nothing
/// else plays.
#[test]
fn a_340_ms_channel_alignment_delays_an_impulse_by_16_320_frames() {
    let mut show = new_show();
    add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Mono, 0);
    show.channels[0].align_ms = 340.0;
    show.channels[0]
        .sends
        .push(BusSend::new(bus, Tap::PostFader));
    let mut engine = offline(&show, 1, 1, 1);
    assert_eq!(engine.control().capabilities().max_channel_delay_ms, 340.0);
    let latency = usize::try_from(engine.control().latency()).unwrap();
    let arrival = 16_320 + latency;
    let mut input = Planar::new(1, arrival + 2 * usize::from(BLOCK));
    input.channel_mut(0)[0] = 1.0;
    let output = engine.render(&input);
    let heard: Vec<usize> = (0..output.frames())
        .filter(|&frame| output.channel(0)[frame] != 0.0)
        .collect();
    assert_eq!(heard, vec![arrival]);
}
