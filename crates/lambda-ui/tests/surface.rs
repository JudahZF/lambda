//! The Mackie Control surface section of Setup against the fake engine, on
//! an `egui::Context` without a window.

mod support;

use egui::Vec2;
use lambda_protocol::{HostChange, HostRequest, RecButton, SurfaceSettings, SurfaceUnit};
use lambda_ui::FakeLink;
use lambda_ui::screens::setup::Section;
use support::demo_show;
use support::harness::{Harness, Painted};

/// The last painted `text` on the screen: the surface section is below the
/// MIDI port lists, which show the same names.
fn last(painted: &[Painted], text: &str) -> egui::Pos2 {
    painted
        .iter()
        .filter(|line| line.text == text && line.shown)
        .max_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .unwrap_or_else(|| panic!("{text} is not on the screen"))
        .rect
        .center()
}

/// Review finding H1: a picked input whose name matches no output made a
/// draft equal to "no surface", so the pick was gone in the same frame. The
/// input and the output of most USB devices have different names. They are
/// picked one after the other, the draft stays, and Apply sends them.
#[test]
fn ports_with_different_names_are_picked_in_any_order_and_applied() {
    let fake = FakeLink::new(demo_show());
    let mut settings = fake.host_settings();
    settings.midi_available = Some(vec!["X-Touch In".into(), "Keys".into()]);
    settings.midi_outputs_available = Some(vec!["X-Touch Out".into(), "Lamps".into()]);
    fake.set_host_settings(settings);
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1600.0, 3000.0);
    ui.frames(4);
    ui.open_setup(Section::Control);
    let painted = ui.frames(2);
    ui.click(last(&painted, "X-Touch Out"));
    let painted = ui.frames(3);
    assert!(
        painted
            .iter()
            .any(|line| line.text == "no input → X-Touch Out"),
        "the output pick stays"
    );
    ui.click(last(&painted, "X-Touch In"));
    let painted = ui.frames(3);
    ui.click(last(&painted, "Apply"));
    ui.frames(3);
    let applied = SurfaceSettings {
        units: vec![SurfaceUnit {
            input: "X-Touch In".into(),
            output: "X-Touch Out".into(),
            extender: false,
        }],
        rec: RecButton::Off,
    };
    assert_eq!(
        fake.host_requests().last(),
        Some(&HostRequest::Change(vec![HostChange::Surface(Some(
            applied.clone()
        ))]))
    );
    assert_eq!(fake.host_settings().surface, Some(applied));
}
