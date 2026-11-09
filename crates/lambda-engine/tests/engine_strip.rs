//! Offline renders of the strip and send rules of `spec/dsp/base.md`
//! ("Engine signal widths"): what a mute stops and what it does not.

#![allow(clippy::float_cmp, reason = "the expected samples are exact")]

use std::num::NonZeroU16;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ClockSource,
    InputPatch, InsertCount, IoChannel, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue,
    Show, ShowId, Solo, SourceSide, Tap,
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
    show.channels
        .push(Channel::new(id, "ch", width, InsertCount::Four));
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
        source: OutputSource::Cue,
        output: IoChannel(1),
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
