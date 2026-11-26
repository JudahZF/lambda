//! The Automix popover follows the engine's answer.

mod support;

use egui::Pos2;
use lambda_model::{AutomixGroup, AutomixGroupId, Edit};
use lambda_ui::{FakeLink, Overlay, Screen};
use support::demo_show;
use support::harness::{Harness, last_edits, shows};

/// "+ New group" keeps the new group shown while the engine has not
/// answered ("Adding Automix 1…"), and shows it, empty, once it has; it
/// does not fall back to the first group in between.
#[test]
fn a_new_group_stays_shown_until_the_engine_adds_it() {
    let mut show = demo_show();
    let panel = AutomixGroupId(uuid::Uuid::from_u128(0xa1));
    let mut group = AutomixGroup::new(panel, "Panel");
    group
        .members
        .push(lambda_model::AutomixMember::new(support::KICK));
    show.automix.push(group);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.app.view_mut().overlay = Some((Overlay::Automix(None), Pos2::new(16.0, 120.0)));
    let painted = ui.frames(2);
    assert!(shows(&painted, "1 open of 1") || shows(&painted, "0 open of 1"));
    fake.hold(true);
    ui.click_text("+ New group");
    let painted = ui.frames(3);
    assert!(matches!(&last_edits(&fake)[..], [Edit::AddAutomixGroup(_)]));
    assert!(shows(&painted, "Adding Automix 1…"), "the new group waits");
    assert!(!shows(&painted, "Remove group"), "Panel is not shown");
    fake.hold(false);
    let painted = ui.frames(3);
    assert!(shows(&painted, "0 open of 0"), "the new group, empty");
}
