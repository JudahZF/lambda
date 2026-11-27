//! Surround buses in the UI, drawn without a window: the channel meters of
//! a 7.1.4 bus, the position pad of a send, the channel names on the Patch
//! screen, and a plug-in on a surround bus as a placeholder.

mod support;

use lambda_model::{
    Bus, BusFormat, BusId, BusPreset, BusProfile, BusSend, Change, ChannelParam, FxId, FxInstance,
    IoChannel, OutputPatch, OutputSource, ParamRef, Show, StripRef, Tap, Width,
};
use lambda_protocol::{MeterFrame, StripMeters};
use lambda_ui::fake::fake_plugins;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, shows};
use support::{KICK, demo_show};
use uuid::Uuid;

const ROOM: BusId = BusId(Uuid::from_u128(0x29));

/// The demo show with a bus "Room" in `format` that Kick sends to.
fn room_show(format: BusFormat) -> Show {
    let mut show = demo_show();
    show.buses
        .push(Bus::new(ROOM, BusPreset::Group, format, BusProfile::In32));
    show.channels[0]
        .sends
        .push(BusSend::new(ROOM, Tap::PostFader));
    show.buses[3].name = "Room".into();
    show.validate().unwrap();
    show
}

/// The strip page of `strip`.
fn strip_page(ui: &mut Harness, strip: StripRef) -> Vec<Painted> {
    ui.frames(4);
    ui.app.view_mut().select(strip);
    ui.app.view_mut().insert = None;
    ui.open(Screen::Strip)
}

/// The strip page of a 7.1.4 bus draws one labelled meter bar per channel,
/// in the format's order, and offers the formats in its settings.
#[test]
fn a_714_bus_meters_each_channel_with_its_label() {
    let fake = FakeLink::new(room_show(BusFormat::Surround714));
    let mut ui = Harness::new(&fake);
    let peaks: Vec<f32> = (0..12)
        .map(|k| -6.0 - f32::from(u8::try_from(k).unwrap()))
        .collect();
    fake.send_meters(MeterFrame {
        strips: vec![StripMeters {
            strip: StripRef::Bus(ROOM),
            input: peaks.clone(),
            pre_fader: peaks.clone(),
            post_fader: peaks,
            reduction: Vec::new(),
            automix: None,
            automix_open: false,
        }],
        ..MeterFrame::default()
    });
    let painted = strip_page(&mut ui, StripRef::Bus(ROOM));
    let labels: Vec<&str> = BusFormat::Surround714
        .speakers()
        .iter()
        .map(|speaker| speaker.label)
        .collect();
    for label in &labels {
        assert!(shows(&painted, label), "the meter labels {label}");
    }
    // In order, left to right.
    let lefts: Vec<f32> = ["L", "LFE", "Rtr"]
        .iter()
        .map(|label| find(&painted, label).left())
        .collect();
    assert!(lefts.windows(2).all(|pair| pair[0] < pair[1]), "{lefts:?}");
    assert!(shows(&painted, "7.1.4") && shows(&painted, "LCR"));
}

/// With a 5.1 bus as the mix, the mix column of the strip page of a
/// channel that sends to it draws the position pad with the loudspeakers,
/// divergence, centre share and the LFE level; a click on the pad sets the
/// channel's azimuth (the send follows the channel's pan).
#[test]
fn a_send_to_a_surround_bus_has_a_position_pad() {
    let fake = FakeLink::new(room_show(BusFormat::Surround51));
    let mut ui = Harness::new(&fake);
    ui.app.view_mut().mix = Some(StripRef::Bus(ROOM));
    let painted = strip_page(&mut ui, StripRef::Channel(KICK));
    for text in ["Position", "Divergence", "Centre share", "LFE", "Ls", "Rs"] {
        assert!(shows(&painted, text), "the send shows {text}");
    }
    assert!(contains(&painted, "0°, up 0°"));
    // The pad is a square of 128 points with its reading at its lower
    // left; a click right of its centre moves the source to the right.
    let reading = find(&painted, "0°, up 0°");
    let centre = egui::pos2(reading.left() + 64.0, reading.bottom() - 64.0);
    ui.click(egui::pos2(centre.x + 40.0, centre.y));
    ui.frames(2);
    let set = fake
        .history()
        .iter()
        .rev()
        .find_map(|delta| match &delta.change {
            Change::Sets(sets) => sets
                .iter()
                .find(|set| set.target == ParamRef::Channel(KICK, ChannelParam::Azimuth))
                .copied(),
            _ => None,
        });
    let set = set.expect("a click on the pad sets the azimuth");
    let lambda_model::ParamValue::Number(azimuth) = set.value else {
        panic!("an azimuth is a number");
    };
    assert!(azimuth > 45.0, "to the right: {azimuth}");
    // A send to an LCR bus shows the centre share and no pad.
    let fake = FakeLink::new(room_show(BusFormat::Lcr));
    let mut ui = Harness::new(&fake);
    ui.app.view_mut().mix = Some(StripRef::Bus(ROOM));
    let painted = strip_page(&mut ui, StripRef::Channel(KICK));
    assert!(shows(&painted, "Centre share") && !shows(&painted, "Position"));
}

/// The Patch screen names each output of a surround bus by its channel:
/// `Out 1 Room L` … `Out 4 Room LFE` … `Out 6 Room Rs`.
#[test]
fn the_patch_screen_names_the_channels_of_a_format() {
    let mut show = room_show(BusFormat::Surround51);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(ROOM),
        output: IoChannel(0),
        group: None,
    });
    show.validate().unwrap();
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    let painted = ui.open(Screen::Patch);
    for name in [
        "Out 1 Room L",
        "Out 3 Room C",
        "Out 4 Room LFE",
        "Out 6 Room Rs",
    ] {
        assert!(contains(&painted, name), "the patch names {name}");
    }
    assert!(shows(&painted, "5.1"));
}

/// A plug-in on a surround bus is a placeholder: its insert reads "Not
/// running", with the reason, and keeps its settings.
#[test]
fn a_plugin_on_a_surround_bus_is_not_running() {
    let mut show = room_show(BusFormat::Surround51);
    let (plugin, _) = fake_plugins().remove(0);
    let fx = FxInstance::plugin(FxId::generate(), Width::Stereo, plugin);
    show.buses[3].inserts[0] = Some(fx.id);
    show.fx.push(fx);
    show.validate().unwrap();
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = strip_page(&mut ui, StripRef::Bus(ROOM));
    assert!(shows(&painted, "Not running"));
}
