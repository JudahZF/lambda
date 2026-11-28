//! The way out of a DSP budget refusal: the show's banner says what the
//! numbers are and what gives room, with Setup and "Measure again"; the
//! Costs row of Setup measures again on a second click.

mod support;

use egui::Vec2;
use lambda_model::ObjectRef;
use lambda_protocol::{ClockReport, HostReport, HostRequest, InputReport, Limit, Reason};
use lambda_ui::screens::notice::report_notices;
use lambda_ui::screens::setup::Section;
use lambda_ui::{FakeLink, NoticeAction, Screen};
use support::demo_show;
use support::harness::{Harness, contains, shows};

/// A host report of a show that is over the DSP budget, as on the first
/// Mac run: the reason names every object that costs DSP time.
fn over_budget(objects: Vec<ObjectRef>) -> HostReport {
    HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: vec![Reason {
            limit: Limit::DspBudget,
            needed: 2_190_000,
            available: 930_000,
            objects,
        }],
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: None,
        devices: None,
        vm: None,
        preamps: Vec::new(),
        compensation: None,
        renderers: Vec::new(),
        drivers: Vec::new(),
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    }
}

/// True while the fake got `MeasureCosts`.
fn measured(fake: &FakeLink) -> bool {
    fake.host_requests().contains(&HostRequest::MeasureCosts)
}

/// The banner of a show over the DSP budget gives the numbers and what
/// helps, names no objects (they are the whole show), and has Setup and
/// "Measure again". On the Mixer's one notice row at 1280 px, "Measure
/// again" takes two clicks and sends the request; Setup opens Setup's
/// Engine between them and keeps the arm.
#[test]
fn a_dsp_budget_refusal_says_what_helps_and_offers_setup_and_measure_again() {
    let show = demo_show();
    let objects: Vec<ObjectRef> = (show.channels.iter())
        .map(|channel| ObjectRef::Channel(channel.id))
        .chain(show.buses.iter().map(|bus| ObjectRef::Bus(bus.id)))
        .chain(show.fx.iter().map(|fx| ObjectRef::Fx(fx.id)))
        .collect();
    let report = over_budget(objects);
    let notices = report_notices(&report, 0.0, Some(&show), false);
    let [notice] = &notices[..] else {
        panic!("one notice: {notices:?}");
    };
    assert_eq!(
        notice.message,
        "Audio is silent. DSP budget: the show needs 2.19 ms per block and the budget is \
         0.93 ms. A larger block, more workers or a higher budget give more room (Setup, \
         Engine)."
    );
    assert_eq!(
        notice.actions,
        [NoticeAction::OpenSetup, NoticeAction::MeasureCosts]
    );

    let fake = FakeLink::new(show);
    fake.send_host(report);
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1280.0, 800.0);
    ui.frames(4);
    let painted = ui.open(Screen::Mixer);
    assert!(contains(&painted, "DSP budget: the show needs 2.19 ms"));
    assert!(shows(&painted, "Setup") && shows(&painted, "Measure again"));
    ui.click_text("Measure again");
    assert!(!measured(&fake), "the first click only arms it");
    let painted = ui.frames(2);
    assert!(shows(&painted, "Confirm measure"));
    // The notice's Setup, under the top bar's tab of the same name, opens
    // Engine and keeps the arm, which the notice still shows.
    let notice = (painted.iter())
        .filter(|line| line.text == "Setup")
        .max_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .expect("the notice's Setup");
    ui.click(notice.rect.center());
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().screen, Screen::Setup);
    assert_eq!(
        ui.app.view_mut().setup.section,
        Section::Engine,
        "the notice is about the engine's costs"
    );
    assert!(shows(&painted, "Confirm measure"), "the arm stays");
    ui.click_text("Confirm measure");
    assert!(measured(&fake), "the second click measures");
}

/// The Costs row of Setup: "Measure again" beside where the costs come
/// from, a two-step action as "Restart the engine" with the note of what
/// it does; after the second click the row says that the engine measures.
#[test]
fn the_costs_row_measures_again_on_a_second_click() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let note = "Measures how long each block of processing takes on this machine. Audio stops \
                for some seconds. Close other heavy apps first.";
    let painted = ui.open_setup(Section::Engine);
    assert!(shows(&painted, "Measure again"));
    assert!(
        !contains(&painted, "Close other heavy apps first."),
        "the note shows only while armed"
    );
    let painted = ui.click_text("Measure again");
    assert!(!measured(&fake), "the first click only arms it");
    assert!(shows(&painted, "Confirm measure"));
    assert!(
        contains(&painted, "Close other heavy apps first."),
        "{note}"
    );
    let painted = ui.click_text("Confirm measure");
    assert!(measured(&fake));
    assert!(shows(&painted, "Measuring on this machine…"));
    assert!(
        !shows(&painted, "Measure again"),
        "no second request while it measures"
    );
}
