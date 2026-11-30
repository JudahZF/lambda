//! The Setup and Patch screens against the fake engine, on an
//! `egui::Context` without a window: host settings, the rate, port names
//! and the patch matrix.

mod support;

use egui::Pos2;
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, Change, Channel, ChannelId, ClockSource, Edit, InputPatch,
    IoChannel, MidiChannel, MidiMessage, MidiPattern, SampleRate, Show, ShowId, SourceSide, U7,
    Width,
};
use lambda_protocol::{Backend, BackendKind, ExtraDevice, HostChange, HostRequest, RackPlatform};
use lambda_ui::fake::LOCAL_DEVICE;
use lambda_ui::screens::setup::{Page, Section};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, shows};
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
    ui.open(Screen::Setup);
    ui.frames(4);
    assert_eq!(fake.host_requests(), [HostRequest::Read], "one read");
    for (page, words) in [
        (Page::Devices, &["Audio device", "Network audio"][..]),
        (Page::Plugins, &["Scan again"]),
        (
            Page::Midi,
            &["MIDI inputs", "X-Touch", "MIDI outputs", "Lamps"],
        ),
    ] {
        let painted = ui.open_page(page);
        for words in words {
            assert!(contains(&painted, words), "Setup lacks {words:?}");
        }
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

/// A new show rate starts a new session. The row says that audio stops
/// before the first click; the first click only asks and says it again; the
/// second commits `SetRate`.
#[test]
fn a_rate_change_asks_first() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open_setup(Section::Audio);
    assert!(contains(
        &painted,
        "A rate change stops the audio for a moment."
    ));
    let painted = ui.click_text("Use 96 kHz");
    assert_eq!(fake.show().rate, SampleRate::Hz48000, "one click asks");
    assert!(contains(
        &painted,
        "Tap again to confirm. A rate change stops the audio for a moment."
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
    // A tap selects the cross point; Apply patches it.
    ui.click(Pos2::new(column, row));
    ui.click_text("Apply");
    ui.frames(2);
    assert!(
        fake.show().patch.inputs.iter().any(|patch| {
            (patch.channel, patch.side, patch.input) == (KICK, SourceSide::A, IoChannel(2))
        }),
        "a click on Kick and input 3 patches it"
    );
}

/// Finding U6: by touch the matrix never patches on a touch. A tap selects
/// a cross point and the bar says what Apply does; only Apply patches. A
/// drag across the grid scrolls it and patches nothing.
#[test]
fn a_touch_matrix_patches_only_on_apply() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    let painted = ui.click_text("Matrix");
    let column = find(&painted, "3").center().x;
    let row = find(&painted, "Kick").center().y;
    let before = fake.show().patch.inputs;
    ui.drag(
        Pos2::new(column, row),
        Pos2::new(column, row + 120.0),
        6,
        false,
    );
    ui.frames(2);
    assert_eq!(fake.show().patch.inputs, before, "a drag patches nothing");
    let painted = ui.frames(2);
    let column = find(&painted, "3").center().x;
    let row = find(&painted, "Kick").center().y;
    ui.click(Pos2::new(column, row));
    let painted = ui.frames(2);
    assert_eq!(fake.show().patch.inputs, before, "a tap patches nothing");
    assert!(
        contains(&painted, "In 3 to Kick"),
        "the bar says what changes"
    );
    ui.click_text("Apply");
    assert!(
        fake.show().patch.inputs.iter().any(|patch| {
            (patch.channel, patch.side, patch.input) == (KICK, SourceSide::A, IoChannel(2))
        }),
        "Apply patches Kick to input 3"
    );
}

/// Finding P1: a touch selection names its strip and its port, not a row.
/// After another client moves the strip, Apply still patches that strip;
/// after it removes the strip, the selection ends and the bar says so.
#[test]
fn a_touch_selection_follows_its_strip_or_ends() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    let tap = |ui: &mut Harness, painted: &[Painted], column: &str| {
        let at = Pos2::new(
            find(painted, column).center().x,
            find(painted, "Kick").center().y,
        );
        ui.click(at);
        ui.frames(2)
    };
    let painted = ui.click_text("Matrix");
    tap(&mut ui, &painted, "3");
    fake.commit(Change::Edits(vec![Edit::MoveChannel {
        channel: KICK,
        to: 1,
    }]));
    let painted = ui.frames(3);
    assert!(
        contains(&painted, "In 3 to Kick"),
        "the same patch after a move"
    );
    ui.click_text("Apply");
    let kick_on = |input| {
        fake.show().patch.inputs.iter().any(|patch| {
            (patch.channel, patch.side, patch.input) == (KICK, SourceSide::A, IoChannel(input))
        })
    };
    assert!(kick_on(2), "Apply patches Kick, now the second row");
    let painted = ui.frames(2);
    tap(&mut ui, &painted, "4");
    fake.commit(Change::Edits(vec![Edit::RemoveChannel(KICK)]));
    let painted = ui.frames(3);
    assert!(contains(&painted, "The patch changed. Select again."));
    assert!(!shows(&painted, "Apply"));
}

/// Finding B3: a prompt holds what it showed of one engine. A new link to
/// a second engine at the same revision, on the same device, ends every
/// pending prompt: the matrix Replace prompt and the shortcut prompts.
#[test]
fn a_new_link_ends_every_pending_prompt() {
    use lambda_model::{OutputPatch, OutputSource};
    use lambda_protocol::Revision;
    use lambda_ui::screens::patch::matrix::Confirm;
    use lambda_ui::screens::soundcheck::Armed;
    let mut show = local_show();
    show.apply(&[Edit::PatchOutput(OutputPatch::new(
        OutputSource::Bus(MAIN),
        IoChannel(0),
    ))])
    .expect("Main on Out 1-2");
    let fake = FakeLink::new(show.clone());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    let edits = vec![Edit::PatchOutput(OutputPatch::new(
        OutputSource::Cue(lambda_model::CueId::A),
        IoChannel(0),
    ))];
    let device = Some((BackendKind::Jack, LOCAL_DEVICE.to_owned()));
    let confirm = Confirm::new(&show, edits, Revision(0), device);
    let view = ui.app.view_mut();
    view.patch.matrix.confirm = Some(confirm.clone());
    view.patch.shortcut = Some((Armed::RecPatch, confirm));
    ui.frames(2);
    assert!(ui.app.view_mut().patch.matrix.confirm.is_some(), "it waits");
    let second = FakeLink::new(show);
    ui.app.replace_link(Box::new(second.clone()), None);
    ui.frames(4);
    let view = ui.app.view_mut();
    assert_eq!(view.patch.matrix.confirm, None);
    assert_eq!(view.patch.shortcut, None);
}

/// Findings P1, S1: a recording patch shortcut that replaces a feed asks
/// first and holds what its prompt showed, also the feed that it replaces.
/// When another client repatches that Rec track from another source, the
/// edits stay equal but the prompt ends and says so, and the next click
/// sends nothing: it asks again.
#[test]
fn a_stale_shortcut_prompt_sends_nothing() {
    use lambda_model::{OutputPatch, OutputSource, VIRTUAL_BASE};
    let mut show = local_show();
    show.apply(&[Edit::PatchOutput(OutputPatch::new(
        OutputSource::Bus(MAIN),
        IoChannel(VIRTUAL_BASE),
    ))])
    .expect("Main on Rec 1-2");
    let fake = FakeLink::new(show);
    fake.push(lambda_protocol::EngineMessage::Recorder(Box::new(
        lambda_protocol::RecorderState {
            tracks: 64,
            players: 64,
            ..lambda_protocol::RecorderState::default()
        },
    )));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    ui.click_text("Virtual soundcheck…");
    let painted = ui.click_text("Patch all channel inputs to Rec");
    assert!(contains(&painted, "This replaces Main on the Rec tracks."));
    fake.commit(Change::Edits(vec![Edit::PatchOutput(OutputPatch::new(
        OutputSource::Cue(lambda_model::CueId::A),
        IoChannel(VIRTUAL_BASE),
    ))]));
    let outputs = fake.show().patch.outputs;
    let painted = ui.frames(3);
    assert!(contains(&painted, "The patch changed. Select again."));
    ui.click_text("Patch all channel inputs to Rec");
    assert_eq!(fake.show().patch.outputs, outputs, "nothing was sent");
}

/// Finding S2 (round 7): a Start that would put a channel on a Play track
/// that the player's file does not have (here: no file) says so and needs
/// a second, deliberate press; the first press changes nothing.
#[test]
fn a_soundcheck_start_into_silence_needs_a_second_press() {
    let mut show = local_show();
    show.apply(&[Edit::PatchInput(InputPatch {
        channel: KICK,
        side: SourceSide::B,
        input: IoChannel(lambda_model::VIRTUAL_BASE),
    })])
    .expect("Kick's B on Play 1");
    let fake = FakeLink::new(show);
    fake.push(lambda_protocol::EngineMessage::Recorder(Box::new(
        lambda_protocol::RecorderState {
            tracks: 64,
            players: 64,
            ..lambda_protocol::RecorderState::default()
        },
    )));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    ui.click_text("Virtual soundcheck…");
    let painted = ui.click_text("Start: 1 channel to B · 1 will be silent");
    assert!(!fake.show().soundcheck.is_on(), "the first press asks");
    assert!(contains(&painted, "1 channel will be silent. Start anyway"));
    ui.click_text("1 channel will be silent. Start anyway");
    assert!(fake.show().soundcheck.is_on());
}

/// Finding D5 (pass 8): the second press of Start holds for what the first
/// one showed. A file that the player loads between the presses changes
/// which channels play silence, and leaving the panel ends the prompt: in
/// both cases the next press asks again and starts nothing.
#[test]
fn a_soundcheck_start_prompt_ends_when_its_warning_changes() {
    let mut show = local_show();
    show.apply(&[
        Edit::PatchInput(InputPatch {
            channel: KICK,
            side: SourceSide::B,
            input: IoChannel(lambda_model::VIRTUAL_BASE),
        }),
        Edit::PatchInput(InputPatch {
            channel: KEYS,
            side: SourceSide::B,
            input: IoChannel(lambda_model::VIRTUAL_BASE + 1),
        }),
    ])
    .expect("Kick's B on Play 1, Keys' on Play 2-3");
    let fake = FakeLink::new(show);
    let recorder = |tracks: Option<u16>| {
        lambda_protocol::EngineMessage::Recorder(Box::new(lambda_protocol::RecorderState {
            tracks: 64,
            players: 64,
            player: tracks.map(|tracks| lambda_protocol::Player {
                file: "take.wav".into(),
                tracks,
                frames: 48_000,
                position: 0,
                playing: false,
                looping: false,
                underruns: 0,
                levels: vec![0.0; usize::from(tracks)],
            }),
            ..lambda_protocol::RecorderState::default()
        }))
    };
    fake.push(recorder(None));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    ui.click_text("Virtual soundcheck…");
    let painted = ui.click_text("Start: 2 channels to B · 2 will be silent");
    assert!(contains(
        &painted,
        "2 channels will be silent. Start anyway"
    ));
    // A one-track file: Kick plays, Keys is still silent.
    fake.push(recorder(Some(1)));
    let painted = ui.frames(3);
    assert!(!contains(
        &painted,
        "2 channels will be silent. Start anyway"
    ));
    ui.click_text("Start: 2 channels to B · 1 will be silent");
    assert!(
        !fake.show().soundcheck.is_on(),
        "the warning changed: it asks again"
    );
    // Away and back: the prompt ends.
    ui.open(Screen::Mixer);
    let painted = ui.open(Screen::Patch);
    assert!(contains(
        &painted,
        "Start: 2 channels to B · 1 will be silent"
    ));
    ui.click_text("Start: 2 channels to B · 1 will be silent");
    assert!(
        !fake.show().soundcheck.is_on(),
        "the panel was left: it asks again"
    );
    ui.click_text("1 channel will be silent. Start anyway");
    assert!(fake.show().soundcheck.is_on());
}

/// Finding K4: the virtual soundcheck. "Virtual soundcheck…" opens the
/// panel and changes nothing; Start puts the channels with a B patch on B
/// and keeps the others live; the top bar says so on another screen; its
/// Return to live puts back the sources from before.
#[test]
fn a_virtual_soundcheck_starts_from_its_panel_and_returns_from_any_screen() {
    let mut show = local_show();
    show.apply(&[Edit::PatchInput(InputPatch {
        channel: KICK,
        side: SourceSide::B,
        input: IoChannel(4),
    })])
    .expect("the B patch is valid");
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    let source = |id| (fake.show().channel(id)).map(|channel| channel.source);
    let revision = fake.revision();
    ui.click_text("Virtual soundcheck…");
    assert_eq!(fake.revision(), revision, "the panel changes nothing");
    ui.click_text("Start: 1 channel to B");
    assert_eq!(source(KICK), Ok(SourceSide::B));
    assert_eq!(source(KEYS), Ok(SourceSide::A), "no B patch: it stays live");
    let painted = ui.open(Screen::Mixer);
    assert!(contains(
        &painted,
        "Virtual soundcheck: 1 channel on source B"
    ));
    ui.click_text("Return to live");
    assert_eq!(source(KICK), Ok(SourceSide::A));
    assert!(!fake.show().soundcheck.is_on());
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
    ui.open_setup(Section::Audio);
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
        // In the same card: another card's Apply may stand beside it.
        .filter(|line| {
            line.text == "Apply"
                && line.rect.top() > below.top()
                && (0.0..lambda_ui::theme::CARD).contains(&(line.rect.left() - below.left()))
        })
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
    // A tap selects the cross point; Apply patches it.
    ui.click(Pos2::new(column, row));
    ui.click_text("Apply");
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
    ui.open_page(Page::Plugins);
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
        // In the same card: another card's Apply may stand beside it.
        .filter(|line| {
            line.text == "Apply"
                && line.rect.top() > below.top()
                && (0.0..lambda_ui::theme::CARD).contains(&(line.rect.left() - below.left()))
        })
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

/// Finding D7 (pass 8): a Mackie port row whose reason does not fit shows
/// the reason once on hover, not twice.
#[test]
fn a_cut_mackie_port_row_has_one_hover() {
    // A port name long enough that the row has no room for the reason.
    const EXT: &str = "X-Touch Extender, USB MIDI port 2 of the stage rack";
    let fake = FakeLink::new(local_show());
    let mut settings = fake.host_settings();
    let unit = |port: &str, extender| lambda_protocol::SurfaceUnit {
        input: port.into(),
        output: port.into(),
        extender,
    };
    settings.surface = Some(lambda_protocol::SurfaceSettings {
        units: vec![unit("X-Touch", false), unit(EXT, true)],
        rec: lambda_protocol::RecButton::default(),
    });
    settings.midi_available = Some(vec!["X-Touch".into(), EXT.into()]);
    settings.midi_outputs_available = Some(vec!["X-Touch".into(), EXT.into()]);
    fake.set_host_settings(settings);
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole page, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.frames(4);
    ui.open_page(Page::Surface);
    let painted = ui.click_text("Edit");
    let why = "Another unit of the surface uses this port.";
    assert!(
        !contains(&painted, why),
        "the reason does not fit in the row"
    );
    let list = find(&painted, "Unit 1 input");
    let row = (painted.iter())
        .filter(|line| line.text == EXT && line.shown)
        .filter(|line| line.rect.top() > list.bottom())
        .map(|line| line.rect.center())
        .next()
        .expect("unit 1 lists the extender's port");
    ui.frame(vec![egui::Event::PointerMoved(row)]);
    let hovered = ui.frames(60);
    let count = (hovered.iter()).filter(|line| line.text == why).count();
    assert_eq!(count, 1, "one hover");
}

/// Finding P2 (round 8): Esc disarms every two-step action that keeps its
/// own state: the soundcheck Start into silence, Revoke of a remote client,
/// and Remove group in the Automix popover (Esc closes the popover first;
/// it opens again with nothing armed).
#[test]
fn esc_disarms_start_revoke_and_automix_remove() {
    let mut show = local_show();
    show.apply(&[Edit::PatchInput(InputPatch {
        channel: KICK,
        side: SourceSide::B,
        input: IoChannel(lambda_model::VIRTUAL_BASE),
    })])
    .expect("Kick's B on Play 1");
    let fake = FakeLink::new(show);
    fake.push(lambda_protocol::EngineMessage::Recorder(Box::new(
        lambda_protocol::RecorderState {
            tracks: 64,
            players: 64,
            ..lambda_protocol::RecorderState::default()
        },
    )));
    fake.set_clients(vec![lambda_protocol::PairedClient {
        id: lambda_protocol::PairedId(1),
        name: "FOH laptop".into(),
        access: lambda_protocol::Access::Full,
        sessions: 0,
        seen: None,
    }]);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Patch);
    ui.click_text("Virtual soundcheck…");
    let painted = ui.click_text("Start: 1 channel to B · 1 will be silent");
    assert!(contains(&painted, "1 channel will be silent. Start anyway"));
    let painted = ui.key(egui::Key::Escape);
    assert!(
        shows(&painted, "Start: 1 channel to B · 1 will be silent"),
        "Start"
    );

    ui.open_setup(Section::Clients);
    ui.click_text("Show remote clients");
    let painted = ui.click_text("Revoke");
    assert!(contains(&painted, "Confirm revoke"));
    let painted = ui.key(egui::Key::Escape);
    assert!(!contains(&painted, "Confirm revoke"), "Revoke");

    let mut show = support::demo_show();
    let group = lambda_model::AutomixGroup::new(
        lambda_model::AutomixGroupId(Uuid::from_u128(0xa1)),
        "Panel",
    );
    show.automix.push(group);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    let popover = Some((lambda_ui::Overlay::Automix(None), Pos2::new(16.0, 120.0)));
    ui.app.view_mut().overlay = popover.clone();
    ui.frames(2);
    let painted = ui.click_text("Remove group");
    assert!(contains(&painted, "Confirm remove"));
    ui.key(egui::Key::Escape);
    ui.app.view_mut().overlay = popover;
    let painted = ui.frames(2);
    assert!(shows(&painted, "Remove group"), "Automix");
    assert!(!contains(&painted, "Confirm remove"), "Automix");
}

/// Setup shows one section at a time, so a click on another section in the
/// picker ends what waits for a second click (an arm, a picked clock
/// source), which would wait out of sight, and stops MIDI learn (its form
/// no longer shows), also for a message in the frame of the click.
#[test]
fn a_new_section_disarms_its_confirmation_and_stops_learn() {
    let fake = FakeLink::new(support::demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open_setup(Section::Engine);
    let painted = ui.click_text("Restart the engine");
    assert!(shows(&painted, "Confirm restart"));
    ui.click_text("Show");
    let painted = ui.click_text("Engine");
    assert!(shows(&painted, "Restart the engine"));
    assert!(!contains(&painted, "Confirm restart"), "the arm went");
    // "Measure again" too, with no budget notice to show it.
    let painted = ui.click_text("Measure again");
    assert!(shows(&painted, "Confirm measure"));
    ui.click_text("Show");
    let painted = ui.click_text("Engine");
    assert!(
        !contains(&painted, "Confirm measure"),
        "the measure arm went"
    );

    // A picked clock source waits for Switch on its own, not as an arm.
    ui.click_text("Audio");
    let painted = ui.click_text("fake-device");
    assert!(contains(&painted, "Audio stops while the engine restarts"));
    ui.click_text("Show");
    let painted = ui.click_text("Audio");
    assert!(
        !contains(&painted, "Audio stops while the engine restarts"),
        "the pick went"
    );

    ui.click_text("Control");
    ui.click_text("Fader");
    ui.click_text("Learn");
    assert!(ui.app.view_mut().setup.learning);
    // A MIDI message in the frame of the click on Audio binds nothing.
    let audio = find(&ui.frames(1), "Audio").center();
    let button = |pressed| egui::Event::PointerButton {
        pos: audio,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    ui.frame(vec![egui::Event::PointerMoved(audio)]);
    ui.frame(vec![button(true)]);
    fake.send_midi(MidiPattern {
        channel: MidiChannel::new(0).expect("channel 1"),
        message: MidiMessage::ControlChange(U7::new(7).expect("a CC number")),
    });
    ui.frame(vec![button(false)]);
    ui.frames(2);
    assert!(!ui.app.view_mut().setup.learning, "learn stopped");
    assert!(fake.show().midi.0.is_empty(), "nothing bound");
}
