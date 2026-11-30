//! The mixer bank: a column's processing block opens the strip page on an
//! insert in one tap and its menu on a long press, and its Solo key sends
//! what the Cue column's switch sets. Headless, against the fake engine.

mod support;

use egui::Pos2;
use lambda_model::{FxId, FxInstance, FxKind, InsertSlot, Show, Solo, StripRef, Width};
use lambda_ui::{FakeLink, Overlay, Screen};
use support::harness::{Harness, Painted, find};
use support::{KICK, VOX, demo_show};
use uuid::Uuid;

/// Vox's EQ, at its insert 3.
const EQ: FxId = FxId(Uuid::from_u128(0x61));

/// The demo show with a 4-band EQ at Vox's insert 3.
fn show() -> Show {
    let mut show = demo_show();
    show.fx.push(FxInstance::new(EQ, FxKind::Eq4, Width::Mono));
    show.channels[1].inserts[2] = Some(EQ);
    show.validate().expect("the fixture is valid");
    show
}

/// The centre of the painted `text` nearest `near`.
fn nearest(painted: &[Painted], text: &str, near: Pos2) -> Pos2 {
    (painted.iter())
        .filter(|line| line.text == text)
        .map(|line| line.rect.center())
        .min_by(|a, b| a.distance(near).total_cmp(&b.distance(near)))
        .unwrap_or_else(|| panic!("nothing painted {text:?}"))
}

/// One click on the EQ picture of a mixer column opens the strip page of
/// that strip on its EQ.
#[test]
fn one_click_on_the_eq_picture_opens_the_strip_page_on_the_eq() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    ui.click(find(&painted, "4-band EQ").center());
    ui.frames(2);
    let view = ui.app.view_mut();
    assert_eq!(view.screen, Screen::Strip);
    assert_eq!(view.selected, Some(StripRef::Channel(VOX)));
    assert_eq!(view.insert, Some(2), "the EQ's insert position");
}

/// A long press on an insert tile opens the insert menu of its position,
/// and its release does not open the strip page. A short tap does.
#[test]
fn a_long_press_on_an_insert_tile_opens_the_insert_menu() {
    let fake = FakeLink::new(show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let eq = find(&painted, "4-band EQ").center();
    ui.drag(eq, eq, 1, true);
    ui.frames(20);
    assert_eq!(ui.app.view_mut().overlay, None, "not yet at 0.35 s");
    ui.frames(20);
    let slot = InsertSlot {
        strip: StripRef::Channel(VOX),
        index: 2,
    };
    assert!(matches!(
        ui.app.view_mut().overlay,
        Some((Overlay::SlotMenu(at), _)) if at == slot
    ));
    ui.release(eq);
    ui.frames(2);
    let view = ui.app.view_mut();
    assert!(matches!(view.overlay, Some((Overlay::SlotMenu(_), _))));
    assert_eq!(view.screen, Screen::Mixer, "the release is not a tap");
}

/// The Solo key sends what the Cue column's switch sets (PFL, then AFL),
/// reads the solo that is on while it is lit, and a tap on a lit key
/// clears that solo, also while the switch sets the other one.
#[test]
fn the_solo_key_sends_the_switch_and_clears_the_solo_that_is_on() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    // From the left, the first Solo key is Kick's, the second Vox's.
    let mut keys: Vec<Pos2> = (painted.iter())
        .filter(|line| line.text == "Solo")
        .map(|line| line.rect.center())
        .collect();
    keys.sort_by(|a, b| a.x.total_cmp(&b.x));
    let (kick, vox) = (keys[0], keys[1]);
    let solo = |fake: &FakeLink, strip| {
        let show = fake.show();
        show.channel(strip).expect("the channel").solo
    };

    ui.click(kick);
    let painted = ui.frames(2);
    assert_eq!(solo(&fake, KICK), Solo::Pfl);
    assert!(
        nearest(&painted, "PFL", kick).distance(kick) < 1.0,
        "Kick's key reads PFL"
    );

    ui.click(find(&painted, "AFL").center());
    ui.frames(2);
    ui.click(vox);
    let painted = ui.frames(2);
    assert_eq!(solo(&fake, VOX), Solo::Afl);
    assert!(
        nearest(&painted, "AFL", vox).distance(vox) < 1.0,
        "Vox's key reads AFL"
    );
    assert!(
        nearest(&painted, "PFL", kick).distance(kick) < 1.0,
        "Kick's stays PFL"
    );

    ui.click(kick);
    ui.frames(2);
    assert_eq!(solo(&fake, KICK), Solo::Off, "a tap clears the PFL");
    assert_eq!(solo(&fake, VOX), Solo::Afl);
}
