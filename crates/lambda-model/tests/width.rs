//! Width changes (`Edit::SetWidth`): a strip changes between mono and
//! stereo and keeps its identity, its values and every reference to it.

#![allow(clippy::float_cmp, reason = "the tests check exact stored values")]

#[path = "support/example.rs"]
mod example;

use lambda_model::{
    Bus, BusId, BusParam, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam,
    DirectTap, Edit, IoChannel, MidiAction, MidiBinding, MidiChannel, MidiMessage, MidiPattern,
    ModelError, ObjectRef, OutputPatch, OutputSource, ParamRef, Ramp, RecallScope, SceneId,
    StereoMode, StripRef, Tap, U7, Width,
};
use uuid::Uuid;

use example::*;

fn set_width(strip: StripRef, width: Width) -> Edit {
    Edit::SetWidth { strip, width }
}

/// Kick (mono, HPF and a compressor with a stored value, two sends, a
/// direct output, a layer column, a safe, two MIDI bindings and scene
/// values) goes to stereo and back. Only the widths change; back at mono
/// the show is the original again.
#[test]
fn a_width_change_keeps_the_strip_and_every_reference_to_it() {
    let mut original = example_show();
    let hpf = original.fx.iter_mut().find(|fx| fx.id == HPF).unwrap();
    hpf.bypass = true;
    original.midi.0.push(MidiBinding {
        pattern: MidiPattern {
            channel: MidiChannel::new(1).unwrap(),
            message: MidiMessage::ControlChange(U7::new(10).unwrap()),
        },
        action: MidiAction::SetParam {
            target: ParamRef::Channel(KICK, ChannelParam::Pan),
            min: -100.0,
            max: 100.0,
        },
    });
    original.channels[0].pan = -40.0;
    original.channels[0].sends[0].pan = 25.0;
    original.validate().unwrap();

    let mut show = original.clone();
    show.apply(&[set_width(StripRef::Channel(KICK), Width::Stereo)])
        .unwrap();
    let kick = show.channel(KICK).unwrap();
    let before = original.channel(KICK).unwrap();
    assert_eq!(kick.width, Width::Stereo);
    assert_eq!(
        Channel {
            width: Width::Mono,
            ..kick.clone()
        },
        *before,
        "only the width changes on the channel"
    );
    assert_eq!(show.channels[0].id, KICK, "the channel keeps its position");
    for id in [HPF, COMP] {
        let (new, old) = (show.fx(id).unwrap(), original.fx(id).unwrap());
        assert_eq!(new.width, Width::Stereo);
        assert_eq!(
            (new.kind, &new.params, new.bypass),
            (old.kind, &old.params, old.bypass)
        );
    }
    assert_eq!(show.scenes, original.scenes);
    assert_eq!(show.safes, original.safes);
    assert_eq!(show.midi, original.midi);
    assert_eq!(show.layers, original.layers);
    assert_eq!(show.patch, original.patch, "the patch does not move");

    show.apply(&[set_width(StripRef::Channel(KICK), Width::Mono)])
        .unwrap();
    assert_eq!(show, original);

    // Keys holds a plug-in. The model does not know its channel counts, so
    // the instance takes the new width with its data; the host runs it.
    let mut keys = original.clone();
    keys.apply(&[set_width(StripRef::Channel(KEYS), Width::Mono)])
        .unwrap();
    let (new, old) = (keys.fx(PLUGIN).unwrap(), original.fx(PLUGIN).unwrap());
    assert_eq!(new.width, Width::Mono);
    assert_eq!((new.bypass, &new.plugin), (old.bypass, &old.plugin));

    // The same width changes nothing.
    show.apply(&[set_width(StripRef::Channel(KICK), Width::Mono)])
        .unwrap();
    assert_eq!(show, original);
}

/// To mono, the right polarity goes back to off. A scene body keeps the
/// values that store it, and a recall skips them. (The MIDI map cannot
/// bind a switch, so no binding names the right polarity.)
#[test]
fn going_to_mono_removes_the_stereo_only_values() {
    let mut show = example_show();
    let strip = StripRef::Channel(KICK);
    show.apply(&[set_width(strip, Width::Stereo)]).unwrap();
    show.channels[0].invert[1] = true;
    let scene = show
        .capture_scene(
            SceneId(Uuid::from_u128(0x42)),
            2,
            "Stereo kick",
            Ramp::ZERO,
            RecallScope::everything(),
        )
        .unwrap();
    let right = ParamRef::Channel(KICK, ChannelParam::InvertRight);
    let body = show.scene_content(&scene).unwrap();
    assert!(body.values.iter().any(|setting| setting.target == right));
    show.apply(&[Edit::PutScene(scene.clone())]).unwrap();

    show.apply(&[set_width(strip, Width::Mono)]).unwrap();
    assert_eq!(show.channel(KICK).unwrap().invert, [true, false]);
    let stereo_only = [
        right,
        ParamRef::Channel(KICK, ChannelParam::StereoMode),
        ParamRef::Channel(KICK, ChannelParam::StereoWidth),
    ];
    let plan = show.plan_recall(&scene, &body);
    assert!(
        (plan.start.iter().chain(&plan.end)).all(|set| !stereo_only.contains(&set.target)),
        "a recall skips the stereo-only values"
    );
    assert_eq!(show.scene(scene.id).unwrap().body, scene.body);
    assert_eq!(
        show.param(&right),
        Err(ModelError::NoSuchParam(right)),
        "a mono channel has no right polarity"
    );
}

/// The stereo mode and width of a channel, and the right polarity and
/// follow pan of a bus, exist only at stereo. Going to mono sets each back
/// to its default and removes the MIDI binding that names them, so the
/// show stays valid. A scene body keeps them; a recall skips them.
#[test]
fn going_to_mono_resets_the_stereo_image_and_the_bus_stereo_values() {
    let mut show = example_show();
    let kick = StripRef::Channel(KICK);
    let main = StripRef::Bus(MAIN);
    assert_eq!(
        show.bus(MAIN).unwrap().format,
        lambda_catalogue::BusFormat::Stereo
    );
    show.apply(&[set_width(kick, Width::Stereo)]).unwrap();
    show.channels[0].stereo_mode = StereoMode::MidSide;
    show.channels[0].stereo_width = 50.0;
    let main_index = show.buses.iter().position(|bus| bus.id == MAIN).unwrap();
    show.buses[main_index].invert[1] = true;
    show.buses[main_index].follow_pan = false;
    let width = ParamRef::Channel(KICK, ChannelParam::StereoWidth);
    let stereo_only = [
        width,
        ParamRef::Channel(KICK, ChannelParam::StereoMode),
        ParamRef::Bus(MAIN, BusParam::InvertRight),
        ParamRef::Bus(MAIN, BusParam::FollowPan),
    ];
    show.midi.0.push(MidiBinding {
        pattern: MidiPattern {
            channel: MidiChannel::new(1).unwrap(),
            message: MidiMessage::ControlChange(U7::new(30).unwrap()),
        },
        action: MidiAction::SetParam {
            target: width,
            min: 0.0,
            max: 100.0,
        },
    });
    let scene = show
        .capture_scene(
            SceneId(Uuid::from_u128(0x43)),
            3,
            "Stereo image",
            Ramp::ZERO,
            RecallScope::everything(),
        )
        .unwrap();
    let body = show.scene_content(&scene).unwrap();
    for target in stereo_only {
        assert!(body.values.iter().any(|setting| setting.target == target));
    }
    show.apply(&[Edit::PutScene(scene.clone())]).unwrap();
    show.validate().unwrap();
    let bindings = show.midi.0.len();

    // The main bus has outputs 1 and 2; at mono it keeps output 1.
    show.apply(&[set_width(kick, Width::Mono), set_width(main, Width::Mono)])
        .unwrap();
    let channel = show.channel(KICK).unwrap();
    assert_eq!(channel.stereo_mode, StereoMode::LeftRight);
    assert_eq!(channel.stereo_width, 100.0);
    let bus = show.bus(MAIN).unwrap();
    assert_eq!(bus.invert, [false, false]);
    assert!(bus.follow_pan);
    let plan = show.plan_recall(&scene, &body);
    for target in stereo_only {
        assert!(!(plan.start.iter().chain(&plan.end)).any(|set| set.target == target));
        assert_eq!(show.param(&target), Err(ModelError::NoSuchParam(target)));
    }
    assert_eq!(show.midi.0.len(), bindings - 1, "the width binding went");
    show.validate().unwrap();
}

/// A bus with an output patch takes the next output too. A channel with a
/// direct output does the same. Back at mono each patch keeps its first
/// output.
#[test]
fn outputs_follow_the_width_from_their_first_channel() {
    let mut show = example_show();
    show.apply(&[
        set_width(StripRef::Bus(MON), Width::Stereo),
        set_width(StripRef::Channel(KICK), Width::Stereo),
    ])
    .unwrap();
    assert_eq!(show.patch, example_show().patch);
    // Mon (at 2) now feeds 3, and Kick's direct output (at 6) feeds 7.
    for (second, source) in [
        (3, OutputSource::Bus(MON)),
        (
            7,
            OutputSource::Direct {
                channel: KICK,
                tap: DirectTap::PreInsert,
            },
        ),
    ] {
        let mut unpatched = show.clone();
        unpatched
            .apply(&[Edit::UnpatchOutput(IoChannel(second))])
            .unwrap();
        assert!(!unpatched.patch.outputs.iter().any(|o| o.source == source));
    }

    show.apply(&[
        set_width(StripRef::Bus(MON), Width::Mono),
        set_width(StripRef::Channel(KICK), Width::Mono),
    ])
    .unwrap();
    assert_eq!(show, example_show());
}

/// Each refused width change names its fault, and the show is unchanged:
/// an input pair past the last I/O channel, a second output that another
/// source feeds, an output pair past the last I/O channel, a bus profile
/// that the wider source overfills, and a missing strip.
#[test]
fn refused_width_changes_leave_the_show_unchanged() {
    let last = IoChannel(u16::MAX);
    let mut base = example_show();
    // Output 7, the pair of Kick's direct output at 6, feeds Vox.
    base.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: VOX,
            tap: DirectTap::PostFader,
        },
        output: IoChannel(7),
        group: None,
    });
    // Output 3, the pair of Mon at 2, feeds Vox too.
    base.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: VOX,
            tap: DirectTap::PreFader,
        },
        output: IoChannel(3),
        group: None,
    });
    // Vox's source B starts at the last input.
    base.patch.inputs[2].input = last;
    base.validate().unwrap();

    let crowded = BusId(Uuid::from_u128(0x2f));
    let mut fan_in = example_show();
    let mut bus = Bus::new(crowded, BusPreset::Group, Width::Mono, BusProfile::In32);
    bus.name = "Full".into();
    fan_in.buses.push(bus);
    let senders: Vec<ChannelId> = (0..32)
        .map(|n| ChannelId(Uuid::from_u128(0x1000 + n)))
        .collect();
    for id in &senders {
        let mut channel = Channel::new(*id, "Sender", Width::Mono);
        channel.sends.push(BusSend::new(crowded, Tap::PostFader));
        fan_in.channels.push(channel);
    }
    fan_in.validate().unwrap();

    let missing = ChannelId(Uuid::from_u128(0x99));
    let cases = [
        (
            &base,
            set_width(StripRef::Channel(VOX), Width::Stereo),
            ModelError::IoChannelRange(last),
        ),
        (
            &base,
            set_width(StripRef::Channel(KICK), Width::Stereo),
            ModelError::OutputConflict(IoChannel(7)),
        ),
        (
            &base,
            set_width(StripRef::Bus(MON), Width::Stereo),
            ModelError::OutputConflict(IoChannel(3)),
        ),
        (
            &fan_in,
            set_width(StripRef::Channel(senders[0]), Width::Stereo),
            ModelError::BusFanIn {
                bus: crowded,
                needed: 33,
                available: 32,
            },
        ),
        (
            &base,
            set_width(StripRef::Channel(missing), Width::Stereo),
            ModelError::NotFound(ObjectRef::Channel(missing)),
        ),
    ];
    for (original, edit, expected) in cases {
        let mut show = original.clone();
        let rename = Edit::RenameShow("Changed".into());
        assert_eq!(show.apply(&[rename, edit]), Err(expected));
        assert_eq!(show, *original);
    }

    let mut out_of_range = example_show();
    out_of_range.patch.outputs[3].output = last;
    out_of_range.validate().unwrap();
    let mut show = out_of_range.clone();
    assert_eq!(
        show.apply(&[set_width(StripRef::Channel(KICK), Width::Stereo)]),
        Err(ModelError::IoChannelRange(last))
    );
    assert_eq!(show, out_of_range);
}
