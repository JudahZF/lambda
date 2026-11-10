//! The Setup and Patch screens against the fake engine, on an
//! `egui::Context` without a window: host settings, the rate, port names
//! and the patch matrix.

mod support;

use egui::Pos2;
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, Channel, ChannelId, ClockSource, Edit, InputPatch,
    IoChannel, SampleRate, Show, ShowId, SourceSide, Width,
};
use lambda_protocol::{Backend, BackendKind, ExtraDevice, HostChange, HostRequest, RackPlatform};
use lambda_ui::fake::LOCAL_DEVICE;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find};
use uuid::Uuid;

const KICK: ChannelId = ChannelId(Uuid::from_u128(0x11));
const KEYS: ChannelId = ChannelId(Uuid::from_u128(0x12));
const MAIN: BusId = BusId(Uuid::from_u128(0x21));

/// A show on the fake's local device: Kick (mono) on input 1, Keys
/// (stereo), and a stereo Main.
fn local_show() -> Show {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Local",
        SampleRate::Hz48000,
        ClockSource::Local(LOCAL_DEVICE.to_owned()),
    );
    show.apply(&[
        Edit::AddChannel {
            channel: Channel::new(KICK, "Kick", Width::Mono),
            at: 0,
        },
        Edit::AddChannel {
            channel: Channel::new(KEYS, "Keys", Width::Stereo),
            at: 1,
        },
        Edit::AddBus {
            bus: Bus::new(MAIN, BusPreset::Main, Width::Stereo, BusProfile::In32),
            at: 0,
        },
        Edit::PatchInput(InputPatch {
            channel: KICK,
            side: SourceSide::A,
            input: IoChannel(0),
        }),
    ])
    .expect("the show is valid");
    show
}

/// Setup reads the host settings once, lists the MIDI inputs and outputs
/// that exist, and a switch sends the new input list as a host settings change. The
/// host's answer shows.
#[test]
fn setup_sends_a_host_change_for_a_changed_setting() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Setup);
    ui.frames(4);
    assert_eq!(fake.host_requests(), [HostRequest::Read], "one read");
    for words in [
        "Audio and I/O",
        "MIDI inputs",
        "X-Touch",
        "MIDI outputs",
        "Lamps",
        "Network audio",
        "Scan again",
    ] {
        assert!(contains(&painted, words), "Setup lacks {words:?}");
    }
    let painted = ui.frames(1);
    let row = find(&painted, "X-Touch");
    let switch = painted
        .iter()
        .filter(|line| line.text == "Off" && (line.rect.center().y - row.center().y).abs() < 4.0)
        .map(|line| line.rect.center())
        .next()
        .expect("the X-Touch switch");
    ui.click(switch);
    let painted = ui.frames(2);
    assert_eq!(
        fake.host_requests().last(),
        Some(&HostRequest::Change(vec![HostChange::MidiInputs(vec![
            "X-Touch".to_owned()
        ])]))
    );
    assert_eq!(fake.host_settings().midi_inputs, ["X-Touch"]);
    assert!(contains(&painted, "Saved."));
}

/// A new show rate starts a new session, so the first click only asks and
/// says that audio stops; the second commits `SetRate`.
#[test]
fn a_rate_change_asks_first() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Setup);
    let painted = ui.click_text("Use 96 kHz");
    assert_eq!(fake.show().rate, SampleRate::Hz48000, "one click asks");
    assert!(contains(
        &painted,
        "A new rate starts a new session: audio stops for a moment."
    ));
    ui.click_text("Confirm 96 kHz");
    assert_eq!(fake.show().rate, SampleRate::Hz96000);
}

/// Where the device names its channels, the Patch screen shows the name
/// with the number; the matrix patches a cross point with one click.
#[test]
fn the_patch_screen_shows_port_names_and_the_matrix_patches() {
    let fake = FakeLink::new(local_show());
    let names = |kind: &str| (1..=16).map(|n| format!("system:{kind}_{n}")).collect();
    fake.set_port_names(names("capture"), names("playback"));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Patch);
    assert!(
        contains(&painted, "In 1 · system:capture_1"),
        "the input picker names the port"
    );

    let painted = ui.click_text("Matrix");
    assert!(contains(&painted, "Source A") && contains(&painted, "Source B"));
    let column = find(&painted, "3").center().x;
    let row = find(&painted, "Kick").center().y;
    ui.click(Pos2::new(column, row));
    ui.frames(2);
    assert!(
        fake.show().patch.inputs.iter().any(|patch| {
            (patch.channel, patch.side, patch.input) == (KICK, SourceSide::A, IoChannel(2))
        }),
        "a click on Kick and input 3 patches it"
    );
}

/// "All to B" puts every channel on source B in one request, and "All to
/// A" puts them back: the switch of a virtual soundcheck.
#[test]
fn all_channels_switch_to_one_source() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    ui.click_text("All to B");
    assert!(
        fake.show()
            .channels
            .iter()
            .all(|channel| channel.source == SourceSide::B)
    );
    ui.click_text("All to A");
    assert!(
        fake.show()
            .channels
            .iter()
            .all(|channel| channel.source == SourceSide::A)
    );
}

/// A Core Audio device of the fake, with `names` for its channels.
fn core_audio(uid: &str, inputs: u16, outputs: u16, names: [Vec<String>; 2]) -> Backend {
    let [input_names, output_names] = names;
    Backend {
        kind: BackendKind::CoreAudio,
        name: uid.to_owned(),
        inputs,
        outputs,
        input_names,
        output_names,
    }
}

/// The local show on the Core Audio device "interface".
fn core_audio_show() -> Show {
    let mut show = local_show();
    show.clock = ClockSource::Local("interface".to_owned());
    show
}

/// The centre of the switch `word` on the line of a painted `row`.
fn switch(painted: &[Painted], row: &str, word: &str) -> Pos2 {
    painted
        .iter()
        .filter(|line| line.text == row)
        .find_map(|name| {
            painted.iter().find(|line| {
                line.text == word && (line.rect.center().y - name.rect.center().y).abs() < 4.0
            })
        })
        .map_or_else(
            || panic!("no {word:?} switch for {row:?}"),
            |line| line.rect.center(),
        )
}

/// On a Core Audio clock, Setup lists the other Core Audio devices and a
/// stored device that is gone. A device that is turned on comes after the
/// stored ones, and Apply asks again because a new session starts.
#[test]
fn more_devices_append_in_order_and_ask_first() {
    let fake = FakeLink::new(core_audio_show());
    let none = || [Vec::new(), Vec::new()];
    fake.set_local_backends(vec![
        core_audio("interface", 2, 2, none()),
        core_audio("mic", 1, 0, none()),
        core_audio("loopback", 2, 2, none()),
    ]);
    let mut settings = fake.host_settings();
    settings.devices = vec![ExtraDevice {
        uid: "usb".to_owned(),
        name: "USB mixer".to_owned(),
        inputs: 4,
        outputs: 4,
        present: false,
    }];
    fake.set_host_settings(settings);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Setup);
    let painted = ui.frames(2);
    for words in [
        "More devices",
        "USB mixer",
        "4 in, 4 out",
        "1 in, 0 out",
        "Not connected",
    ] {
        assert!(contains(&painted, words), "Setup lacks {words:?}");
    }
    assert!(
        painted
            .iter()
            .filter(|line| line.text == "interface")
            .count()
            == 1,
        "the clock device is not an extra device"
    );

    ui.click(switch(&painted, "loopback", "Off"));
    let painted = ui.frames(2);
    let below = find(&painted, "More devices");
    let apply = painted
        .iter()
        .filter(|line| line.text == "Apply" && line.rect.top() > below.top())
        .min_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .expect("the Apply of the devices")
        .rect
        .center();
    ui.click(apply);
    let painted = ui.frames(2);
    assert_eq!(fake.host_settings().devices.len(), 1, "one click asks");
    assert!(contains(&painted, "A new device list starts a new session"));
    ui.click_text("Confirm apply");
    assert_eq!(
        fake.host_requests().last(),
        Some(&HostRequest::Change(vec![HostChange::Devices(vec![
            "usb".to_owned(),
            "loopback".to_owned()
        ])]))
    );
    let uids: Vec<String> = fake
        .host_settings()
        .devices
        .into_iter()
        .map(|device| device.uid)
        .collect();
    assert_eq!(uids, ["usb", "loopback"]);
}

/// With extra devices, the backend of the clock device has every channel
/// of the layout and a name for each, so the Patch screen offers the
/// channels of the extra devices by name.
#[test]
fn the_patch_screen_offers_the_channels_of_extra_devices() {
    let fake = FakeLink::new(core_audio_show());
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    fake.set_local_backends(vec![core_audio(
        "interface",
        5,
        2,
        [
            names(&[
                "Interface 1",
                "Interface 2",
                "Mic 1",
                "Loopback 1",
                "Loopback 2",
            ]),
            names(&["Interface 1", "Interface 2"]),
        ],
    )]);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Patch);
    assert!(contains(&painted, "In 1 · Interface 1"));

    let painted = ui.click_text("Matrix");
    let column = find(&painted, "5").center().x;
    let row = find(&painted, "Kick").center().y;
    ui.click(Pos2::new(column, row));
    ui.frames(2);
    assert!(
        fake.show().patch.inputs.iter().any(|patch| {
            (patch.channel, patch.side, patch.input) == (KICK, SourceSide::A, IoChannel(4))
        }),
        "the matrix offers input 5, the last of the layout"
    );
    let painted = ui.click_text("List");
    assert!(contains(&painted, "In 5 · Loopback 2"));
}

/// Setup shows the rack time of each qualified block size and marks none
/// as changed by default; a new value goes to the host only after the
/// second click, because racks are admitted again in a new session.
#[test]
fn the_rack_times_show_and_an_edit_sends_the_change() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Setup);
    let painted = ui.frames(2);
    for words in [
        "Native, 64 frames",
        "Native, 128 frames",
        "Reset to measured values",
    ] {
        assert!(contains(&painted, words), "Setup lacks {words:?}");
    }
    assert!(!painted.iter().any(|line| line.text == "changed"));
    let field = switch(&painted, "Native, 64 frames", "300");
    ui.click(field);
    ui.frames(1);
    ui.modifiers = egui::Modifiers::COMMAND;
    ui.key(egui::Key::A);
    ui.modifiers = egui::Modifiers::NONE;
    ui.type_text("250");
    ui.key(egui::Key::Enter);
    let painted = ui.frames(2);
    let below = find(&painted, "Native, 128 frames");
    let apply = painted
        .iter()
        .filter(|line| line.text == "Apply" && line.rect.top() > below.top())
        .min_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .expect("the Apply of the plug-in limits")
        .rect
        .center();
    ui.click(apply);
    let painted = ui.frames(2);
    assert!(contains(
        &painted,
        "A new rack time or worker cap starts a new session"
    ));
    assert_eq!(fake.host_requests(), [HostRequest::Read], "one click asks");
    ui.click_text("Confirm apply");
    assert_eq!(
        fake.host_requests().last(),
        Some(&HostRequest::Change(vec![HostChange::RackFloor {
            platform: RackPlatform::Native,
            block: 64,
            floor_us: 250,
        }]))
    );
    let painted = ui.frames(2);
    assert!(painted.iter().any(|line| line.text == "changed"));
}
