//! Text and number entry on glass (`docs/ui-design.md` §3.3): the PIN
//! pad, the number pad, the stepper, the on-screen keyboard and the
//! two-step guard's way out. The tests that say "by touch" use taps only:
//! no key events, as on a console with no keyboard.

mod support;

use egui::{Event, Key, Pos2};
use lambda_model::{Preamp, PreampId, PreampTarget, PreampValues, StripRef};
use lambda_ui::screens::setup::Page;
use lambda_ui::theme::{keyboard, pad};
use lambda_ui::{FakeLink, Overlay, Screen};
use support::harness::{Harness, Painted, contains, find, in_row, shows};
use support::{KICK, demo_show};

/// Taps each of `keys` in turn: keys of a pad or of the keyboard.
fn tap_keys(ui: &mut Harness, keys: &[&str]) {
    for key in keys {
        ui.tap_text(key);
    }
}

/// Taps each of `keys` on the on-screen keyboard: the texts in its panel
/// at the foot of the window.
fn tap_keyboard(ui: &mut Harness, keys: &[&str]) {
    for key in keys {
        let painted = ui.frames(1);
        let top = ui.size.y - keyboard::HEIGHT - 12.0;
        let at = (painted.iter())
            .find(|line| line.text == *key && line.rect.top() > top)
            .map_or_else(|| panic!("no key {key:?}"), |line| line.rect.center());
        ui.tap(at);
    }
}

/// The lock cannot shut out a screen with no keyboard: a PIN set on the
/// PIN pad of the Screen panel locks it, a wrong PIN says so in words and
/// keeps it locked, and the right PIN unlocks it, all by touch. A lock with
/// no PIN unlocks with two taps.
#[test]
fn a_pin_locks_and_unlocks_by_touch() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.tap_text("Screen");
    ui.tap_text("Set a PIN…");
    tap_keys(&mut ui, &["4", "7", "1", "1", "Set"]);
    assert_eq!(ui.app.view_mut().surface.draft, "4711");
    ui.tap_text("Lock this screen");
    assert!(ui.app.view_mut().surface.is_locked());

    tap_keys(&mut ui, &["1", "2", "3", "4", "Unlock"]);
    let painted = ui.frames(1);
    assert!(
        ui.app.view_mut().surface.is_locked(),
        "a wrong PIN does not unlock"
    );
    assert!(shows(&painted, "Wrong PIN. Try again."));
    tap_keys(&mut ui, &["4", "7", "1", "1", "Unlock"]);
    assert!(
        !ui.app.view_mut().surface.is_locked(),
        "the right PIN unlocks"
    );

    // With no PIN: Unlock, then the same place again.
    ui.app.view_mut().surface.lock();
    let painted = ui.frames(2);
    let unlock = find(&painted, "Unlock").center();
    ui.tap(unlock);
    assert!(
        ui.app.view_mut().surface.is_locked(),
        "one tap does not unlock"
    );
    ui.tap(unlock);
    assert!(!ui.app.view_mut().surface.is_locked());
}

/// A hardware keyboard types a PIN into the same pad: digits, Backspace
/// and Enter.
#[test]
fn a_hardware_keyboard_types_into_the_pin_pad() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    let surface = &mut ui.app.view_mut().surface;
    surface.draft = "2580".into();
    surface.lock();
    ui.frames(2);
    ui.type_text("2589");
    ui.key(Key::Backspace);
    ui.type_text("0");
    ui.key(Key::Enter);
    assert!(!ui.app.view_mut().surface.is_locked());
}

/// The rename field of a strip takes a touch: the keyboard shows and
/// types into it, and Enter renames the strip, all by touch.
#[test]
fn a_strip_renames_with_the_on_screen_keyboard() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    let strip = StripRef::Channel(KICK);
    ui.app.view_mut().overlay = Some((Overlay::StripSettings(strip), Pos2::new(500.0, 140.0)));
    ui.frames(3);
    let painted = ui.tap_text("Rename");
    ui.tap(field(&painted, "Kick"));
    assert!(keyboard::shows(&ui.ctx), "a touch on the field brings it");
    let painted = ui.frames(1);
    assert!(
        contains(&painted, "Strip name"),
        "its top row names the field"
    );
    tap_keyboard(&mut ui, &["Space", "Shift", "B", "123", "2", "Enter"]);
    assert_eq!(fake.show().channels[0].name, "Kick B2");
    assert!(!keyboard::shows(&ui.ctx), "Enter ends the field");
}

/// The rename field's text, in the popover at the right of the mixer's
/// first columns.
fn field(painted: &[Painted], text: &str) -> Pos2 {
    (painted.iter())
        .filter(|line| line.text == text && line.rect.left() > 500.0)
        .map(|line| line.rect.center())
        .next()
        .unwrap_or_else(|| panic!("no field with {text:?}"))
}

/// PTP priority 1 steps with + and takes a typed value on the number pad;
/// a value out of range is refused with the reason, by touch.
#[test]
fn ptp_priority_steps_and_takes_a_typed_value() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    let painted = ui.open_page(Page::Devices);
    let master = |ui: &mut Harness| ui.app.view_mut().setup.host.master;
    ui.tap(in_row(&painted, "250", "+"));
    assert_eq!(master(&mut ui), Some(Some(251)), "+ steps by one");

    let painted = ui.tap_text("251");
    assert!(pad::is_open(&ui.ctx));
    assert!(shows(&painted, "PTP priority 1") && shows(&painted, "0 to 254"));
    tap_keys(&mut ui, &["3", "0", "0"]);
    let painted = ui.tap_text("OK");
    assert!(pad::is_open(&ui.ctx), "OK refuses a value out of range");
    assert!(shows(&painted, "300 is out of range: 0 to 254."));
    assert_eq!(master(&mut ui), Some(Some(251)));
    ui.tap_text("Cancel");
    assert!(!pad::is_open(&ui.ctx));

    ui.tap_text("251");
    tap_keys(&mut ui, &["1", "2", "OK"]);
    assert!(!pad::is_open(&ui.ctx));
    assert_eq!(master(&mut ui), Some(Some(12)));
}

/// A fader takes a typed level on the number pad, and Default sets 0 dB:
/// the touch way to reset, by touch.
#[test]
fn a_fader_takes_a_typed_level_and_its_default() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    ui.tap(kick_level(&painted, "0.0"));
    let painted = ui.frames(1);
    assert!(shows(&painted, "Kick level"), "the pad names what it sets");
    tap_keys(&mut ui, &["\u{2212}", "1", "2", ".", "5", "OK"]);
    let level = fake.show().channels[0].fader_db;
    assert_eq!(level.to_bits(), (-12.5_f32).to_bits());
    let painted = ui.frames(1);
    ui.tap(kick_level(&painted, "-12.5"));
    ui.tap_text("Default");
    let level = fake.show().channels[0].fader_db;
    assert_eq!(level.to_bits(), 0.0_f32.to_bits(), "Default is 0 dB");
}

/// Kick's level, `text`, at the foot of its column.
fn kick_level(painted: &[Painted], text: &str) -> Pos2 {
    (painted.iter())
        .filter(|line| line.text == text && line.rect.bottom() < 1000.0)
        .min_by(|a, b| a.rect.left().total_cmp(&b.rect.left()))
        .map_or_else(|| panic!("no level {text:?}"), |line| line.rect.center())
}

/// The pairing code on Connect types on the number pad, by touch.
#[test]
fn the_pairing_code_types_on_the_pad() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::desktop(&fake);
    ui.open(Screen::Connect);
    ui.tap_text("six digits");
    tap_keys(&mut ui, &["4", "8", "2"]);
    let painted = ui.frames(1);
    assert!(shows(&painted, "A pairing code is six digits."));
    tap_keys(&mut ui, &["9", "1", "3", "OK"]);
    assert_eq!(ui.app.view_mut().connect.code, "482913");
}

/// An armed guard has a way out on glass: Cancel beside its confirm, and
/// it disarms by itself after its time.
#[test]
fn an_armed_guard_disarms_on_cancel_and_after_its_timeout() {
    let mut show = demo_show();
    show.preamps.push(Preamp {
        id: PreampId(uuid::Uuid::from_u128(0xa1)),
        target: PreampTarget::Local {
            device: "spare".into(),
            input: 0,
        },
        values: PreampValues::default(),
        link: Vec::new(),
    });
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    ui.open_page(Page::Preamps);
    let painted = ui.tap_text("Remove from show");
    assert!(shows(&painted, "Confirm remove") && shows(&painted, "Cancel"));
    let painted = ui.tap_text("Cancel");
    assert!(shows(&painted, "Remove from show"), "Cancel disarms it");
    assert!(ui.app.view_mut().armed.is_none());

    ui.tap_text("Remove from show");
    assert!(ui.app.view_mut().armed.is_some());
    ui.time += lambda_ui::theme::widgets::ARMED_TIME + 0.5;
    let painted = ui.frames(2);
    assert!(ui.app.view_mut().armed.is_none(), "it disarms by itself");
    assert!(shows(&painted, "Remove from show"));
    assert_eq!(fake.show().preamps.len(), 1, "nothing was removed");
}

/// A hardware key press hides the on-screen keyboard at once, and the key
/// reaches the field.
#[test]
fn a_hardware_key_hides_the_keyboard_and_reaches_the_field() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    let strip = StripRef::Channel(KICK);
    ui.app.view_mut().overlay = Some((Overlay::StripSettings(strip), Pos2::new(500.0, 140.0)));
    ui.frames(3);
    let painted = ui.tap_text("Rename");
    ui.tap(field(&painted, "Kick"));
    assert!(keyboard::shows(&ui.ctx));
    ui.frame(vec![
        Event::Key {
            key: Key::X,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
        Event::Text("x".into()),
    ]);
    ui.frames(1);
    assert!(!keyboard::shows(&ui.ctx), "a hardware key hides it");
    assert_eq!(ui.app.view_mut().rename.as_deref(), Some("Kickx"));
}

/// The keyboard shows for a touch only: not for a mouse click, and not at
/// all with the setting off (a browser has its own keyboard).
#[test]
fn the_keyboard_shows_for_a_touch_only_and_only_when_on() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(3);
    let strip = StripRef::Channel(KICK);
    ui.app.view_mut().overlay = Some((Overlay::StripSettings(strip), Pos2::new(500.0, 140.0)));
    ui.frames(3);
    let painted = ui.tap_text("Rename");
    let at = field(&painted, "Kick");
    ui.click(at);
    ui.frames(2);
    assert!(ui.ctx.text_edit_focused(), "the click focused the field");
    assert!(
        !keyboard::shows(&ui.ctx),
        "a mouse click brings no keyboard"
    );

    ui.app.view_mut().keyboard = false;
    ui.click(Pos2::new(1200.0, 600.0));
    ui.frames(2);
    ui.app.view_mut().overlay = Some((Overlay::StripSettings(strip), Pos2::new(500.0, 140.0)));
    let painted = ui.frames(3);
    let painted = if shows(&painted, "Rename") {
        ui.tap_text("Rename")
    } else {
        painted
    };
    ui.tap(field(&painted, "Kick"));
    assert!(ui.ctx.text_edit_focused(), "the touch focused the field");
    assert!(!keyboard::shows(&ui.ctx), "the setting is off: no keyboard");
}
