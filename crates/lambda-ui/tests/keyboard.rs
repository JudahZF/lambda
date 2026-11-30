//! The keyboard and typed values: F1 presses soft key 1, but not while a
//! text field has focus; Up and Down nudge what the selected column's
//! fader sets (the send in a mix); M mutes; Left and Right move the
//! selection, and the fader and mute keys act only where the strip shows;
//! a tap on the level types one; Esc cancels the field before it ends a
//! mix; a double-click on the fader track does nothing.

#![allow(clippy::float_cmp, reason = "the nudged levels are exact in f32")]

mod support;

use egui::{Key, Pos2};
use lambda_model::{
    ChannelParam, MidiAction, ParamRef, SoftKey, SoftKeyAction, SoftKeyId, StripRef,
};
use lambda_ui::theme::pad;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, shows};
use support::{KEYS, KICK, MON, VOX, demo_show};
use uuid::Uuid;

/// The demo show with soft key 1: toggle Kick's mute.
fn fake() -> FakeLink {
    let mut show = demo_show();
    show.soft_keys.push(SoftKey {
        id: SoftKeyId(Uuid::from_u128(0x701)),
        label: "Kick off".into(),
        colour: None,
        action: SoftKeyAction::Control(MidiAction::Toggle(ParamRef::Channel(
            KICK,
            ChannelParam::Mute,
        ))),
    });
    FakeLink::new(show)
}

/// The level reading at the foot of Kick's column, the left-most column:
/// the highest `text` within a column's width of the left-most one (Kick's
/// name bar tile, under it, may show the same text further left).
fn kick_reading(painted: &[Painted], text: &str) -> Pos2 {
    let at = |line: &&Painted| line.text == text;
    let left = painted
        .iter()
        .filter(at)
        .map(|line| line.rect.left())
        .fold(f32::INFINITY, f32::min);
    painted
        .iter()
        .filter(at)
        .filter(|line| line.rect.left() < left + 90.0)
        .map(|line| line.rect.center())
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or_else(|| panic!("no reading {text:?}"))
}

/// A point on Kick's fader track: right of the left-most "-60" mark.
fn kick_track(painted: &[Painted]) -> Pos2 {
    let mark = painted
        .iter()
        .filter(|line| line.text == "-60")
        .map(|line| line.rect)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the mixer draws fader marks");
    Pos2::new(mark.right() + 12.0, mark.center().y - 20.0)
}

fn kick(fake: &FakeLink) -> lambda_model::Channel {
    fake.show().channels[0].clone()
}

/// F1 presses soft key 1 on any screen, and Shift+F1 would press key 13,
/// which the show does not have. While the number pad is open, F1 and M
/// do not act.
#[test]
fn f1_presses_soft_key_1_but_not_while_the_number_pad_is_open() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Meters);
    ui.key(Key::F1);
    assert!(kick(&fake).mute, "F1 toggled Kick's mute");
    ui.modifiers = egui::Modifiers::SHIFT;
    ui.key(Key::F1);
    ui.modifiers = egui::Modifiers::NONE;
    assert!(kick(&fake).mute, "no soft key 13");

    let painted = ui.open(Screen::Mixer);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.click(kick_reading(&painted, "0.0"));
    ui.frames(1);
    assert!(pad::is_open(&ui.ctx), "the number pad is open");
    ui.key(Key::F1);
    ui.key(Key::M);
    assert!(kick(&fake).mute, "no key acts while the pad is open");
}

/// Up and Down nudge the selected strip's fader by 0.5 dB, 0.1 dB with
/// Shift. In a mix the same keys move what the fader shows: the send.
#[test]
fn up_and_down_nudge_the_selected_fader_and_in_a_mix_the_send() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.key(Key::ArrowUp);
    assert_eq!(kick(&fake).fader_db, 0.5);
    ui.modifiers = egui::Modifiers::SHIFT;
    ui.key(Key::ArrowDown);
    ui.modifiers = egui::Modifiers::NONE;
    assert_eq!(kick(&fake).fader_db, 0.4);

    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.frames(2);
    ui.key(Key::ArrowDown);
    let kick = kick(&fake);
    assert_eq!(kick.fader_db, 0.4, "the strip's own fader stays");
    let send = kick.sends.iter().find(|send| send.bus == MON).unwrap();
    assert_eq!(send.level_db, -0.5);
}

/// M toggles the selected strip's mute; Left and Right select the
/// previous and the next strip of the shown layer.
#[test]
fn m_toggles_the_mute_and_left_and_right_move_the_selection() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.key(Key::ArrowRight);
    assert_eq!(
        ui.app.view_mut().selected,
        Some(StripRef::Channel(KICK)),
        "with no selection, the first strip"
    );
    ui.key(Key::M);
    assert!(kick(&fake).mute);
    ui.key(Key::M);
    assert!(!kick(&fake).mute);
    ui.key(Key::ArrowRight);
    ui.key(Key::ArrowRight);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(KEYS)));
    ui.key(Key::ArrowLeft);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(VOX)));
}

/// A click or a tap on a fader's level opens the number pad, and a
/// hardware keyboard types into it: Enter on "−6" (the minus sign) sets
/// -6 dB, on "off" the bottom of the fader; on text that does not read
/// the pad stays open and says so.
#[test]
fn a_typed_level_sets_the_fader() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    ui.click(kick_reading(&painted, "0.0"));
    let painted = ui.frames(1);
    assert!(pad::is_open(&ui.ctx), "one tap opens the pad");
    assert!(shows(&painted, "Kick level"), "the pad names what it sets");
    // Text that does not read keeps the pad, which says so.
    ui.type_text("loud");
    ui.key(Key::Enter);
    let painted = ui.frames(1);
    assert!(pad::is_open(&ui.ctx), "the pad stays open");
    assert!(contains(&painted, "Cannot read this"));
    assert_eq!(kick(&fake).fader_db, 0.0);
    ui.key(Key::Escape);
    let painted = ui.frames(1);
    ui.click(kick_reading(&painted, "0.0"));
    ui.frames(1);
    ui.type_text("−6");
    let painted = ui.key(Key::Enter);
    assert_eq!(kick(&fake).fader_db, -6.0, "the minus sign reads");
    assert!(!pad::is_open(&ui.ctx), "OK closes the pad");
    ui.click(kick_reading(&painted, "-6.0"));
    ui.frames(1);
    ui.type_text("off");
    ui.key(Key::Enter);
    assert_eq!(kick(&fake).fader_db, f32::NEG_INFINITY);
}

/// In a mix, Esc first closes the number pad with no change; only the
/// next Esc ends the mix.
#[test]
fn esc_cancels_the_typed_level_and_keeps_the_mix() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(3);
    ui.click(kick_reading(&painted, "0.0"));
    ui.frames(1);
    assert!(pad::is_open(&ui.ctx), "the number pad is open");
    ui.type_text("-3");
    ui.key(Key::Escape);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    assert!(!pad::is_open(&ui.ctx));
    let send = kick(&fake).sends.into_iter().find(|send| send.bus == MON);
    assert_eq!(send.map(|send| send.level_db), Some(0.0), "no change");
    ui.key(Key::Escape);
    assert_eq!(ui.app.view_mut().mix, None);
}

/// A double-click (two quick taps) on the fader track does nothing: a
/// strip at Off must not jump to unity. No field opens either.
#[test]
fn a_double_click_on_the_fader_track_does_not_reset_it() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.key(Key::ArrowDown);
    assert_eq!(kick(&fake).fader_db, -0.5);
    ui.double_click(kick_track(&painted));
    assert_eq!(kick(&fake).fader_db, -0.5);
    assert!(!ui.ctx.text_edit_focused());
}

/// Up and M act on the selected strip where it shows (the mixer), and do
/// nothing on a screen where it does not (Setup).
#[test]
fn the_fader_and_mute_keys_act_only_where_the_strip_shows() {
    let fake = fake();
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Setup);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.key(Key::ArrowUp);
    ui.key(Key::M);
    assert_eq!(kick(&fake).fader_db, 0.0);
    assert!(!kick(&fake).mute);
    ui.open(Screen::Mixer);
    ui.key(Key::ArrowUp);
    assert_eq!(kick(&fake).fader_db, 0.5);
}
