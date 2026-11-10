//! The input popouts of the strip page: a bus's trim, delay, pre-fader
//! point and follow pan, and a stereo channel's stereo mode.

mod support;

use egui::{Pos2, Vec2};
use lambda_model::{Edit, PreFaderPoint, StereoMode, StripRef};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, last_edits, shows};
use support::{KEYS, KICK, MAIN, MON, demo_show};

/// Opens the input popout of `strip` on the strip page.
fn open_input(ui: &mut Harness, strip: StripRef) -> Vec<Painted> {
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = None;
    ui.open(Screen::Strip)
}

/// Drags the track of the slider whose label is `label` by `dx` pixels.
fn drag_slider(ui: &mut Harness, painted: &[Painted], label: &str, dx: f32) {
    let label = find(painted, label);
    let from = Pos2::new(label.left() + 200.0, label.center().y + 14.0);
    ui.drag(from, from + Vec2::new(dx, 0.0), 6, false);
    ui.frames(2);
}

/// The bus page sets the trim and the delay (which reads also in metres),
/// and its pre-fader point is an edit. A mono bus has no follow pan.
#[test]
fn the_bus_page_sets_trim_delay_and_the_pre_fader_point() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = open_input(&mut ui, StripRef::Bus(MON));
    for text in ["Trim", "Pre-fader sends", "After inserts", "Before inserts"] {
        assert!(shows(&painted, text), "the bus page lacks {text:?}");
    }
    assert!(!contains(&painted, "Follow pan"), "a mono bus has none");

    let bus = || fake.show().bus(MON).cloned().expect("the bus");
    drag_slider(&mut ui, &painted, "Trim", 60.0);
    assert!(bus().trim_db > 1.0, "trim {}", bus().trim_db);
    drag_slider(&mut ui, &painted, "Delay · 0.0 m", 100.0);
    let delay = bus().delay_ms;
    assert!(delay > 10.0, "delay {delay}");
    let painted = ui.frames(1);
    let metres = format!("Delay · {:.1} m", delay * 0.343);
    assert!(shows(&painted, &metres), "the delay reads {metres:?}");

    ui.click_in_row("Pre-fader sends", "Before inserts");
    assert_eq!(bus().pre_point, PreFaderPoint::BeforeInserts);
    assert_eq!(
        last_edits(&fake),
        [Edit::SetPreFaderPoint {
            bus: MON,
            point: PreFaderPoint::BeforeInserts
        }]
    );
}

/// A stereo bus has follow pan; a click turns it off.
#[test]
fn a_stereo_bus_page_switches_follow_pan() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    open_input(&mut ui, StripRef::Bus(MAIN));
    ui.click_in_row("Post-fader sends", "Follow pan");
    assert!(!fake.show().bus(MAIN).expect("the bus").follow_pan);
}

/// A stereo channel's input page sets the stereo mode and has a width; a
/// mono channel shows neither.
#[test]
fn a_stereo_channel_sets_its_stereo_mode_and_a_mono_one_has_none() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = open_input(&mut ui, StripRef::Channel(KEYS));
    assert!(shows(&painted, "Stereo mode") && shows(&painted, "Width"));
    ui.click_in_row("Stereo mode", "M/S");
    let keys = fake.show().channel(KEYS).cloned().expect("the channel");
    assert_eq!(keys.stereo_mode, StereoMode::MidSide);

    let painted = open_input(&mut ui, StripRef::Channel(KICK));
    assert!(shows(&painted, "Trim"));
    assert!(!contains(&painted, "Stereo mode"));
    assert!(!shows(&painted, "Width"));
}
