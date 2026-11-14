//! Output alignment groups on the Patch screen, against the fake engine on
//! an `egui::Context` without a window.

mod support;

use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, Change, Channel, ChannelId, ClockSource, Edit, IoChannel,
    OutputPatch, OutputSource, SampleRate, Show, ShowId, Width,
};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, contains};
use uuid::Uuid;

const VOX: ChannelId = ChannelId(Uuid::from_u128(0x11));
const MAIN: BusId = BusId(Uuid::from_u128(0x21));

/// Vox (mono) and a stereo Main on Out 1–2.
fn show() -> Show {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Groups",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    show.apply(&[
        Edit::AddChannel {
            channel: Channel::new(VOX, "Vox", Width::Mono),
            at: 0,
        },
        Edit::AddBus {
            bus: Bus::new(MAIN, BusPreset::Main, Width::Stereo, BusProfile::In32),
            at: 0,
        },
        Edit::PatchOutput(OutputPatch::new(OutputSource::Bus(MAIN), IoChannel(0))),
    ])
    .expect("the show is valid");
    show
}

/// The Patch screen lists the default group with its latency. Add group
/// makes a group; then each output has a group picker, and a pick puts the
/// output in that group. A fixed latency under one block reads "over".
#[test]
fn the_patch_screen_groups_outputs_and_shows_their_latency() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Patch);
    assert!(contains(&painted, "Alignment groups"));
    assert!(
        contains(&painted, "1.33 ms · 64"),
        "the default group's latency"
    );
    assert!(!contains(&painted, "Group 1"));

    ui.click_text("Add group");
    let group = fake.show().patch.groups[0].id;
    let painted = ui.frames(2);
    // The output row's picker and the list both name the default group.
    let pickers = painted.iter().filter(|line| line.text == "Default").count();
    assert_eq!(pickers, 2, "the output picker and the list row");

    let picker = (painted.iter())
        .filter(|line| line.text == "Default")
        .map(|line| line.rect)
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("the output's group picker");
    ui.click(picker.center());
    let painted = ui.frames(2);
    assert!(contains(&painted, "Alignment group"), "the picker opens");
    // The popover opens under the picker; the list's name field is lower.
    let choice = (painted.iter())
        .filter(|line| line.text == "Group 1" && line.rect.top() > picker.bottom())
        .map(|line| line.rect)
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("Group 1 in the picker");
    ui.click(choice.center());
    ui.frames(2);
    assert_eq!(fake.show().patch.outputs[0].group, Some(group));

    fake.commit(Change::Edits(vec![Edit::SetGroupLatency {
        group: Some(group),
        fixed_us: Some(1_000),
    }]));
    let painted = ui.frames(4);
    assert!(
        contains(&painted, "1.33 ms · 64, over"),
        "48 frames is under one block"
    );
    assert!(
        contains(&painted, "Auto"),
        "a fixed group can return to automatic"
    );
}
