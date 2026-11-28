//! The input popouts of the strip page: a bus's trim, delay, pre-fader
//! point and follow pan, a stereo channel's stereo mode, and the unit of
//! the delays.

mod support;

use egui::{Pos2, Vec2};
use lambda_model::{Edit, PreFaderPoint, StereoMode, StripRef};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, in_row, last_edits, shows};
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

/// The bus page sets the trim and the delay, and its pre-fader point is an
/// edit. A mono bus has no follow pan.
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
    drag_slider(&mut ui, &painted, "Delay", 100.0);
    let delay = bus().delay_ms;
    assert!(delay > 10.0, "delay {delay}");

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
    ui.click(find(&painted, "M/S").center());
    ui.frames(2);
    let keys = fake.show().channel(KEYS).cloned().expect("the channel");
    assert_eq!(keys.stereo_mode, StereoMode::MidSide);

    let painted = open_input(&mut ui, StripRef::Channel(KICK));
    assert!(shows(&painted, "Trim"));
    assert!(!contains(&painted, "Stereo mode"));
    assert!(!shows(&painted, "Width"));
}

/// A delay reads in ms, metres, feet or samples, and a typed value is in
/// the shown unit; the show holds ms. One pick serves the channel delay and
/// the bus delay, and a distance follows the air temperature.
#[test]
fn a_delay_reads_in_each_unit_and_takes_a_typed_value_in_metres() {
    let mut show = demo_show();
    show.channels[0].align_ms = 100.0;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = open_input(&mut ui, StripRef::Channel(KICK));
    over_name(&painted, "Delay", "100 ms");
    // 100 ms at 48 kHz, and at 343.42 m/s (20 °C).
    for (unit, reading) in [
        ("samples", "4800 samples"),
        ("ft", "113 ft"),
        ("m", "34.3 m"),
    ] {
        let painted = ui.click_in_row("Delay unit", unit);
        over_name(&painted, "Delay", reading);
    }
    let painted = ui.frames(30);
    in_row(&painted, "Air temperature", "20 °C");

    // A click on a knob's reading types a value.
    ui.click(over_name(&painted, "Delay", "34.3 m"));
    ui.frames(2);
    ui.type_text("10");
    ui.key(egui::Key::Enter);
    let align = fake.show().channel(KICK).expect("the channel").align_ms;
    let expected = 10.0 / ((331.3 + 0.606 * 20.0) / 1000.0);
    assert!((align - expected).abs() < 1e-3, "align {align} ms");

    let painted = open_input(&mut ui, StripRef::Bus(MON));
    in_row(&painted, "Delay", "0.00 m");
    ui.app.view_mut().delay.temperature_c = 30.0;
    let painted = open_input(&mut ui, StripRef::Channel(KICK));
    // 29.12 ms at 349.48 m/s (30 °C).
    over_name(&painted, "Delay", "10.2 m");
}

/// The centre of `reading` in the window over the name of the input
/// card's knob `name`.
fn over_name(painted: &[Painted], name: &str, reading: &str) -> Pos2 {
    let names: Vec<Pos2> = (painted.iter())
        .filter(|line| line.text == name)
        .map(|line| line.rect.center())
        .collect();
    painted
        .iter()
        .filter(|line| line.text == reading)
        .map(|line| line.rect.center())
        .find(|at| {
            names.iter().any(|below| {
                (below.x - at.x).abs() < 4.0 && (0.0..40.0).contains(&(below.y - at.y))
            })
        })
        .unwrap_or_else(|| panic!("no {reading:?} over {name:?}"))
}

/// Finding U7 (round 7): an exclusive choice has the choice look, never a
/// switch's (a switch is the one thing that lights white). The bus page's
/// input connections, pre-fader point and format, and a channel's source
/// A or B, are no switches.
#[test]
fn exclusive_choices_of_the_strip_page_are_no_switches() {
    use egui::accesskit::Role;
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    let switches = |ui: &Harness| -> Vec<String> {
        (ui.widgets.iter())
            .filter(|(role, ..)| *role == Role::CheckBox)
            .map(|(_, label, _)| label.clone())
            .collect()
    };
    let painted = open_input(&mut ui, StripRef::Bus(MAIN));
    for label in ["After inserts", "Before inserts", "Stereo"] {
        assert!(shows(&painted, label), "the bus page lacks {label:?}");
        assert!(
            !switches(&ui).contains(&label.to_owned()),
            "{label} is a switch"
        );
    }
    let painted = open_input(&mut ui, StripRef::Channel(KICK));
    let source = (painted.iter())
        .find(|line| line.text.starts_with("A · "))
        .map(|line| line.text.clone())
        .expect("the source choice");
    assert!(!switches(&ui).contains(&source), "{source} is a switch");
}
