//! The generator and talkback on the cue column: Talk is momentary or
//! latched, the Generator popover turns the generator on, and while either
//! is on the top bar says so on every screen, with Turn off.

mod support;

use egui::Rect;
use lambda_model::{Edit, IoChannel, Show, Signal};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, last_edits, shows};
use support::{MON, demo_show};

/// The demo show with talkback from input 1 to the monitor bus, renamed
/// Wedge so that its switch is easy to find.
fn show() -> Show {
    let mut show = demo_show();
    show.buses[1].name = "Wedge".into();
    show.talkback.input = Some(IoChannel(0));
    show.talkback.buses = vec![MON];
    show
}

/// The first painted `text` under `anchor` and in its column: a control
/// of the popover whose title is `anchor`.
fn under(painted: &[Painted], anchor: &str, text: &str) -> Rect {
    let anchor = find(painted, anchor);
    painted
        .iter()
        .filter(|line| line.text == text)
        .map(|line| line.rect)
        .filter(|rect| rect.top() > anchor.top() && (rect.left() - anchor.left()).abs() < 120.0)
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap_or_else(|| panic!("no {text:?} under {anchor:?}"))
}

/// Holding Talk turns talkback on; a release after half a second or more
/// turns it off.
#[test]
fn holding_talk_talks_until_the_release() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let talk = find(&painted, "Talk").center();
    ui.drag(talk, talk, 1, true);
    ui.frames(40);
    assert!(fake.show().talkback.on, "on while held");
    ui.release(talk);
    ui.frames(2);
    assert!(!fake.show().talkback.on, "off at the release");
}

/// A tap (a short click, no modifier) latches Talk: it reads "Talk
/// (latched)" and the top bar says "Talkback on"; a tap on the latched
/// Talk releases it.
#[test]
fn a_tap_latches_talk_and_says_so() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let talk = find(&painted, "Talk").center();
    ui.click(talk);
    let painted = ui.frames(2);
    assert!(fake.show().talkback.on, "latched after the release");
    assert!(contains(&painted, "Talk (latched)"));
    assert!(contains(&painted, "Talkback on"));
    ui.click(talk);
    let painted = ui.frames(2);
    assert!(!fake.show().talkback.on);
    assert!(!contains(&painted, "Talkback on"));
}

/// In the Generator popover a bus switch sends the one destination edit
/// and On turns the generator on; then the top bar of another screen says
/// "Generator on" with the kind and level, and its Turn off turns it off.
#[test]
fn the_generator_popover_turns_it_on_and_every_screen_says_so() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    // The cue column's Monitor… holds the Generator entry.
    ui.click_text("Monitor…");
    ui.click_text("Generator…");
    let painted = ui.frames(2);
    ui.click(under(&painted, "Generator", "Wedge").center());
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::SetSignalBus {
            signal: Signal::Generator,
            bus: MON,
            on: true,
        }]
    );
    let painted = ui.frames(1);
    ui.click(under(&painted, "Generator", "On").center());
    ui.frames(2);
    assert!(fake.show().generator.on);
    ui.key(egui::Key::Escape);

    let painted = ui.open(Screen::Setup);
    let words = "Generator on · Sine 1.00 kHz · -20 dBFS";
    assert!(contains(&painted, words), "the state is in the top bar");
    ui.click(find(&painted, "Turn off").center());
    let painted = ui.frames(2);
    assert!(!fake.show().generator.on);
    assert!(!contains(&painted, "Generator on"));
}

/// "Cue B" on the cue column makes Cue B this screen's cue bus: the
/// subscription says so, and a Solo press sets the strip's Cue B solo, not
/// its Cue A solo. Armed solo in place on Cue B renames the channel's
/// Solo keys and says so in the top bar on every screen.
#[test]
fn the_cue_choice_moves_the_solo_buttons_and_solo_in_place_says_so() {
    use lambda_model::{CueId, Solo};
    let mut show = show();
    show.cue_b.solo_in_place = true;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    assert!(
        !contains(&ui.frames(2), "Solo SIP"),
        "Cue A has no solo in place"
    );
    ui.click_text("Cue B");
    let painted = ui.frames(3);
    assert_eq!(
        fake.subscription().map(|subscribe| subscribe.cue_bus),
        Some(CueId::B)
    );
    assert!(contains(&painted, "Cue B: solo in place armed"));
    let solo = find(&painted, "Solo SIP");
    ui.click(solo.center());
    let painted = ui.frames(3);
    let kick = &fake.show().channels[0];
    assert_eq!((kick.solo, kick.solo_b), (Solo::Off, Solo::Pfl));
    assert!(shows(&painted, "PFL SIP"), "the lit key names the solo");
    let painted = ui.open(Screen::Patch);
    assert!(
        contains(&painted, "Cue B: solo in place · "),
        "on every screen"
    );
}

/// The Monitor popover names every control, and while the other cue bus
/// holds solo in place it says who holds it and does not offer to arm.
#[test]
fn the_monitor_popover_names_its_controls_and_who_holds_solo_in_place() {
    let mut show = show();
    show.cue.solo_in_place = true;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole popover, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 2000.0);
    ui.open(Screen::Mixer);
    ui.click_text("Cue B");
    ui.frames(2);
    ui.click_text("Monitor…");
    let painted = ui.frames(2);
    for label in [
        "Dim level",
        "PFL trim",
        "Delay",
        "External input level",
        "Arm solo in place",
    ] {
        assert!(contains(&painted, label), "{label}");
    }
    assert!(contains(&painted, "Cue A holds solo in place"));
    ui.click_text("Arm solo in place");
    ui.frames(2);
    assert!(!fake.show().cue_b.solo_in_place, "the arm is disabled");
}
