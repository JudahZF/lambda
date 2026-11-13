//! The generator and talkback on the cue column: Talk is momentary or
//! latched, the Generator popover turns the generator on, and while either
//! is on the top bar says so on every screen, with Turn off.

mod support;

use egui::Rect;
use lambda_model::{Edit, IoChannel, Show, Signal};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, last_edits};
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

/// Holding Talk turns talkback on; the release turns it off.
#[test]
fn holding_talk_talks_until_the_release() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let talk = find(&painted, "Talk").center();
    ui.drag(talk, talk, 1, true);
    ui.frames(2);
    assert!(fake.show().talkback.on, "on while held");
    ui.release(talk);
    ui.frames(2);
    assert!(!fake.show().talkback.on, "off at the release");
}

/// A Shift-click latches Talk, and the top bar says "Talkback on"; a click
/// on the latched Talk releases it.
#[test]
fn a_shift_click_latches_talk_and_the_top_bar_says_so() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let talk = find(&painted, "Talk").center();
    ui.modifiers = egui::Modifiers::SHIFT;
    ui.click(talk);
    ui.modifiers = egui::Modifiers::NONE;
    let painted = ui.frames(2);
    assert!(fake.show().talkback.on, "latched after the release");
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
    let painted = ui.click_text("Generator…");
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
