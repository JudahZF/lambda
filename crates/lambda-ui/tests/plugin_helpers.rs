//! A host whose plug-in helpers are missing: the operator reads why and
//! what to do where they look for plug-ins.

mod support;

use egui::Pos2;
use lambda_model::{InsertSlot, StripRef};
use lambda_protocol::{ClockReport, HostReport, InputReport};
use lambda_ui::screens::setup::Section;
use lambda_ui::{FakeLink, Overlay, Screen};
use support::harness::{Harness, contains, find, shows};
use support::{KICK, demo_show};

const WHY: &str = "Plug-ins do not run: the helper programs sp-plugin-scanner and \
                   sp-plugin-worker are not in /Applications/Lambda. Build them (README, \
                   Headless engine) and set LAMBDA_PLUGIN_HELPERS, or put them beside the \
                   engine.";

/// Found on a Mac started without Superposition's helpers: Setup showed
/// "Scan again" and no reason. The note of the host report shows above
/// "Scan again" as a warning, and the plug-in browser says in one line
/// that plug-ins do not run, not an empty list.
#[test]
fn setup_and_the_plugin_browser_say_why_plugins_do_not_run() {
    let fake = FakeLink::new(demo_show());
    fake.send_host(HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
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
        plugins: Some(WHY.into()),
    });
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open_setup(Section::Engine);
    assert!(contains(
        &painted,
        "Plug-ins do not run: the helper programs"
    ));
    let note = (painted.iter())
        .find(|line| line.text.contains("Plug-ins do not run"))
        .map(|line| line.rect)
        .expect("the note");
    assert!(
        note.bottom() <= find(&painted, "Scan again").top(),
        "above Scan again"
    );

    let slot = InsertSlot {
        strip: StripRef::Channel(KICK),
        index: 7,
    };
    ui.open(Screen::Mixer);
    ui.app.view_mut().overlay = Some((Overlay::PluginBrowser(slot), Pos2::new(200.0, 200.0)));
    let painted = ui.frames(3);
    assert!(contains(
        &painted,
        "Plug-ins do not run: the helper programs are missing."
    ));
    assert!(!shows(&painted, "Loading plug-ins…"), "no list to wait for");
}
