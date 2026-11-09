//! The verbs of the top bar (Copy, Paste, Reset), names, layer drags and
//! the edits that the strip page and its forms send. Headless, against the
//! fake engine.

mod support;

use egui::{Event, Pos2};
use lambda_model::{Change, FxKind, StripRef};
use lambda_ui::app::Verb;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, shows};
use support::{MON, demo_show};

fn escape(ui: &mut Harness) {
    ui.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
}

/// The number of transactions that the fake committed.
fn transactions(fake: &FakeLink) -> usize {
    fake.history()
        .iter()
        .filter(|delta| matches!(delta.change, Change::Edits(_)))
        .count()
}

/// The centres of each painted `text` in the mixer (over the name bar),
/// left to right.
fn in_mixer(painted: &[Painted], text: &str) -> Vec<Pos2> {
    let mut points: Vec<Pos2> = painted
        .iter()
        .filter(|line| line.text == text && line.rect.top() < 840.0)
        .map(|line| line.rect.center())
        .collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x));
    points
}

/// The label of the armed verb.
fn verb(ui: &mut Harness) -> Option<&'static str> {
    ui.app.view_mut().verb.map(Verb::label)
}

/// Copy takes one insert and disarms; Paste then puts it on two strips, in
/// one transaction each, and stays armed for more. The top bar and the
/// notice say what happened.
#[test]
fn copy_one_insert_then_paste_it_on_two_strips() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.click_text("Copy");
    let painted = ui.frames(1);
    let compressor = in_mixer(&painted, "Compressor")[0];
    ui.click(compressor);
    let painted = ui.frames(2);
    assert_eq!(verb(&mut ui), None, "Copy disarms after one target");
    assert_eq!(
        ui.app.view_mut().screen,
        Screen::Mixer,
        "the slot did not open"
    );
    assert!(shows(&painted, "Copied Compressor from Kick insert 2"));
    assert!(shows(&painted, "Clipboard: Compressor from Kick insert 2"));

    ui.click_text("Paste");
    let before = transactions(&fake);
    let painted = ui.frames(1);
    // The first empty slot of Kick, Vox and Keys; a narrow column says
    // "+ FX".
    let mut empty = in_mixer(&painted, "+ Add FX");
    empty.extend(in_mixer(&painted, "+ FX"));
    empty.sort_by(|a, b| a.x.total_cmp(&b.x));
    ui.click(empty[1]);
    ui.frames(2);
    ui.click(empty[2]);
    let painted = ui.frames(2);
    assert_eq!(transactions(&fake), before + 2, "one transaction per paste");
    assert_eq!(verb(&mut ui), Some("Paste"), "Paste stays armed");
    assert!(ui.app.view_mut().overlay.is_none(), "no FX picker opened");
    assert!(shows(
        &painted,
        "Pasted Compressor from Kick insert 2 to Keys insert 1"
    ));
    let show = fake.show();
    for channel in &show.channels[1..] {
        let fx = channel.inserts[0].and_then(|id| show.fx(id).ok());
        assert_eq!(fx.map(|fx| fx.kind), Some(FxKind::Compressor));
    }
}

/// A strip's processing pastes onto the name tiles of two strips; the
/// tiles do not select, as their usual click would.
#[test]
fn a_strip_pastes_onto_name_tiles() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.click_text("Copy");
    ui.click_text("Kick");
    assert!(ui.app.view_mut().selected.is_none(), "Copy did not select");
    ui.click_text("Paste");
    let before = transactions(&fake);
    ui.click_text("Vox");
    ui.click_text("Keys");
    assert_eq!(transactions(&fake), before + 2);
    assert!(ui.app.view_mut().selected.is_none());
    let show = fake.show();
    let kick = show.channels[0].inserts[1].and_then(|id| show.fx(id).ok());
    for channel in &show.channels[1..] {
        let fx = channel.inserts[1].and_then(|id| show.fx(id).ok());
        assert_eq!(fx.map(|fx| fx.kind), kick.map(|fx| fx.kind));
    }
}

/// Esc first disarms the verb, and only the next Esc ends the mix. While
/// Copy is armed, Mix copies the sends and does not start a mix.
#[test]
fn esc_disarms_the_verb_before_it_ends_the_mix() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.frames(2);
    ui.click_text("Copy");
    escape(&mut ui);
    ui.frames(1);
    assert_eq!(verb(&mut ui), None);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    escape(&mut ui);
    ui.frames(1);
    assert_eq!(ui.app.view_mut().mix, None);

    ui.click_text("Copy");
    let painted = ui.frames(1);
    // Kick's Mix button, in its column.
    ui.click(in_mixer(&painted, "Mix")[0]);
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, None, "no mix started");
    assert!(shows(&painted, "Copied 2 sends from Kick"));
    // A second click on the armed verb's button disarms it too.
    ui.click_text("Paste");
    ui.click_text("Paste");
    assert_eq!(verb(&mut ui), None);
}
