//! Preamp driver packages in the UI (driver plan P3): the Setup driver
//! list in each state with its actions, the link of a driver preamp and a
//! refused link, "Move to…", an input with a bad offer, and the strip page
//! of a driver preamp in each case where the host does not report it and
//! when it runs.

mod support;

use lambda_model::{
    ChannelId, Edit, InputPatch, IoChannel, Preamp, PreampId, PreampTarget, PreampValue,
    PreampValues, Show, SourceSide, StripRef,
};
use lambda_protocol::{
    BadOffer, ClockReport, DriverReport, DriverSettings, DriverState, DriverValue, GainSpan,
    HostChange, HostReport, HostRequest, InputReport, OfferFault, PreampOffer, PreampReport,
};
use lambda_ui::screens::setup::Page;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, in_row, last_edits, shows};
use support::{KICK, VOX, demo_show};
use uuid::Uuid;

const DT: PreampId = PreampId(Uuid::from_u128(0xd1));
const DT_2: PreampId = PreampId(Uuid::from_u128(0xd2));
const STAGE: PreampId = PreampId(Uuid::from_u128(0xd3));

/// Input `input` of the box with ID `1234` behind the `ah-dt` driver.
fn dt(input: u16) -> PreampTarget {
    PreampTarget::Driver {
        driver: "ah-dt".into(),
        device: "1234".into(),
        input,
    }
}

/// Input `input` of a local stage box.
fn stage(input: u16) -> PreampTarget {
    PreampTarget::Local {
        device: "stage".into(),
        input,
    }
}

const VALUES: PreampValues = PreampValues {
    gain_db: 40.0,
    pad: false,
    phantom: false,
    high_pass_hz: None,
};

/// The offer of a DT input: 0 to 60 dB in 1 dB steps, pad and 48 V.
fn offer() -> PreampOffer {
    PreampOffer {
        gain: vec![GainSpan {
            min: 0.0,
            max: 60.0,
            step: 1.0,
        }],
        pad: true,
        phantom: true,
        high_pass: None,
        pad_settle_ms: 100,
    }
}

/// An installed driver called `name`.
fn driver(name: &str, title: &str, state: DriverState) -> DriverReport {
    DriverReport {
        name: name.into(),
        title: title.into(),
        version: "0.1.0".into(),
        state,
        dropped: 0,
        off_offer: 0,
        starts: 0,
        bad_offers: Vec::new(),
        settings: Vec::new(),
    }
}

/// A target that the host reports, owned by this engine.
fn target(target: PreampTarget, name: &str, state: Option<PreampValues>) -> PreampReport {
    PreampReport {
        target,
        name: name.into(),
        inputs: Vec::new(),
        offer: offer(),
        state,
        owner: true,
        unconfirmed: Vec::new(),
        phantom_differs: None,
    }
}

/// A host report with these targets and drivers.
fn report(preamps: Vec<PreampReport>, drivers: Vec<DriverReport>) -> HostReport {
    HostReport {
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
        preamps,
        compensation: None,
        renderers: Vec::new(),
        drivers,
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    }
}

/// The demo show with Kick on In 1 and Vox on In 2, and `preamps`.
fn show(preamps: Vec<Preamp>) -> Show {
    let mut show = demo_show();
    for (channel, input) in [(KICK, 0), (VOX, 1)] {
        show.patch.inputs.push(InputPatch {
            channel,
            side: SourceSide::A,
            input: IoChannel(input),
        });
    }
    show.preamps = preamps;
    show.validate().unwrap();
    show
}

/// A driver preamp on DT input `input`, linked to `link`.
fn dt_preamp(id: PreampId, input: u16, link: Vec<IoChannel>) -> Preamp {
    Preamp {
        id,
        target: dt(input),
        values: VALUES,
        link,
    }
}

/// Opens `page` of Setup, Audio, with the host settings read.
fn open_setup(
    fake: &FakeLink,
    drivers: Vec<DriverSettings>,
    page: Page,
) -> (Harness, Vec<Painted>) {
    let mut settings = fake.host_settings();
    settings.drivers = drivers;
    fake.set_host_settings(settings);
    let mut ui = Harness::new(fake);
    // A window tall enough for the whole driver list, so none of it
    // scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.frames(4);
    let painted = ui.open_page(page);
    (ui, painted)
}

/// The driver changes and requests that the client sent, in order.
fn driver_requests(fake: &FakeLink) -> Vec<HostRequest> {
    (fake.host_requests().into_iter())
        .filter(|request| match request {
            HostRequest::Change(changes) => changes.iter().any(|change| {
                matches!(
                    change,
                    HostChange::DriverOn { .. } | HostChange::DriverSetting { .. }
                )
            }),
            HostRequest::StartDriver(_) => true,
            _ => false,
        })
        .collect()
}

/// Each state of a driver reads in words, with the reason where it does
/// not run, its counters when not 0, and the action that fits: Turn on,
/// Turn off or Start again. A driver whose turn-on failed gets Turn on
/// again. The trust line is above the list.
#[test]
fn the_driver_list_draws_each_state_with_its_words_and_actions() {
    let fake = FakeLink::new(show(Vec::new()));
    let mut running = driver("ah-dt", "Allen & Heath DT", DriverState::Running);
    (running.dropped, running.off_offer, running.starts) = (2, 1, 3);
    fake.send_host(report(
        Vec::new(),
        vec![
            driver("off", "Off box", DriverState::Off),
            driver("changed", "Changed box", DriverState::Changed),
            driver(
                "mac",
                "Mac box",
                DriverState::Unusable("built for macos-aarch64".into()),
            ),
            driver("starting", "Starting box", DriverState::Starting),
            running,
            driver(
                "stopped",
                "Stopped box",
                DriverState::Stopped("it exited with status 1".into()),
            ),
            driver(
                "refused",
                "Refused box",
                DriverState::Stopped("it was not turned on: the package is too large".into()),
            ),
        ],
    ));
    // The stopped driver is on in the settings. The refused one is not:
    // its turn-on failed, so the host has no hash for it.
    let stopped = DriverSettings {
        name: "stopped".into(),
        on: Some(lambda_protocol::PackageHash([1; 32])),
        values: Vec::new(),
    };
    let (mut ui, _) = open_setup(&fake, vec![stopped], Page::Drivers);
    let painted = ui.scroll_to("Preamp drivers");
    assert!(shows(&painted, "Preamp drivers"));
    assert!(shows(
        &painted,
        "A driver is a program that runs with the engine's rights. Turn on only drivers that you trust."
    ));
    for words in [
        "Allen & Heath DT",
        "ah-dt 0.1.0",
        "Starting",
        "Running",
        "Cannot run",
        "Stopped",
        "Changed since it was turned on: turn it on again to run the new files.",
        "Not for this platform or protocol: built for macos-aarch64.",
        "Stopped: it exited with status 1.",
        "2 dropped · 1 gains off the offer · started 3 times",
    ] {
        assert!(shows(&painted, words), "the list lacks {words:?}");
    }
    let count = |words: &str| painted.iter().filter(|line| line.text == words).count();
    assert_eq!(
        count("Turn on"),
        4,
        "off, changed, unusable, and the one whose turn-on failed"
    );
    assert_eq!(count("Turn off"), 3, "starting, running and stopped");
    assert_eq!(
        count("Start again"),
        1,
        "only the stopped driver that is on: the host refuses it for one that is off"
    );
    let scrolled = ui.scroll(egui::Pos2::new(1300.0, 400.0), egui::Vec2::new(0.0, -200.0));
    assert!(shows(
        &scrolled,
        "Stopped: it was not turned on: the package is too large."
    ));
}

/// Turn on needs a second click, with a line that says what it does; then
/// it sends `DriverOn` and the driver runs. Turn off is one click.
#[test]
fn turning_a_driver_on_needs_a_second_click_and_sends_driver_on() {
    let fake = FakeLink::new(show(Vec::new()));
    fake.send_host(report(
        Vec::new(),
        vec![driver("ah-dt", "Allen & Heath DT", DriverState::Off)],
    ));
    let (mut ui, _) = open_setup(&fake, Vec::new(), Page::Drivers);
    let painted = ui.click_text("Turn on");
    assert_eq!(driver_requests(&fake), [], "the first click only arms");
    assert!(shows(
        &painted,
        "Turning it on runs its program with the engine's rights. Esc cancels."
    ));
    let painted = ui.click_text("Confirm turn on");
    let on = HostChange::DriverOn {
        name: "ah-dt".into(),
        on: true,
    };
    assert_eq!(driver_requests(&fake), [HostRequest::Change(vec![on])]);
    assert_eq!(fake.drivers()[0].state, DriverState::Running);
    assert!(fake.host_settings().drivers[0].on.is_some());
    assert!(shows(&painted, "Running") && shows(&painted, "Turn off"));

    ui.click_text("Turn off");
    assert_eq!(fake.drivers()[0].state, DriverState::Off);
    assert!(fake.host_settings().drivers[0].on.is_none());
}

/// Review finding 10: the first click of "Turn on" arms the driver by its
/// name, not its row. A package that sorts in above it does not take the
/// second click; a change of the armed driver's state disarms it.
#[test]
fn turn_on_stays_with_its_driver_when_the_list_changes() {
    let fake = FakeLink::new(show(Vec::new()));
    let b = || driver("b-box", "B box", DriverState::Off);
    fake.send_host(report(Vec::new(), vec![b()]));
    let (mut ui, _) = open_setup(&fake, Vec::new(), Page::Drivers);
    ui.click_text("Turn on");
    let a = driver("a-new", "A new box", DriverState::Off);
    fake.send_host(report(Vec::new(), vec![a, b()]));
    let painted = ui.frames(2);
    let count = |words: &str| painted.iter().filter(|line| line.text == words).count();
    assert_eq!((count("Turn on"), count("Confirm turn on")), (1, 1));
    assert!(
        find(&painted, "Confirm turn on").min.y > find(&painted, "B box").min.y,
        "the confirmation is in B's row"
    );
    ui.click_text("Confirm turn on");
    let on = HostChange::DriverOn {
        name: "b-box".into(),
        on: true,
    };
    assert_eq!(driver_requests(&fake), [HostRequest::Change(vec![on])]);

    // Armed, then its state changes: the arm is gone.
    fake.send_host(report(
        Vec::new(),
        vec![driver("c-box", "C box", DriverState::Off)],
    ));
    ui.frames(2);
    let painted = ui.click_text("Turn on");
    assert!(shows(&painted, "Confirm turn on"));
    fake.send_host(report(
        Vec::new(),
        vec![driver("c-box", "C box", DriverState::Changed)],
    ));
    let painted = ui.frames(2);
    assert!(!shows(&painted, "Confirm turn on"), "disarmed");
    assert!(!shows(
        &painted,
        "Turning it on runs its program with the engine's rights. Esc cancels."
    ));
}

/// A driver's settings come from its manifest (the host report), so a
/// setting has its field, labelled with its title, before any value is
/// stored: the operator can enter the first value.
#[test]
fn a_manifest_setting_has_its_field_before_a_value_is_stored() {
    let fake = FakeLink::new(show(Vec::new()));
    let mut installed = driver("ah-dt", "Allen & Heath DT", DriverState::Off);
    installed.settings = vec![lambda_protocol::ManifestSetting {
        key: "interface".into(),
        title: "Dante interface".into(),
    }];
    fake.send_host(report(Vec::new(), vec![installed]));
    let (mut ui, painted) = open_setup(&fake, Vec::new(), Page::Drivers);
    assert!(contains(&painted, "Dante interface"));
    ui.click(in_row(&painted, "Dante interface", "interface"));
    ui.frames(1);
    ui.type_text("en0");
    ui.key(egui::Key::Enter);
    let setting = HostChange::DriverSetting {
        name: "ah-dt".into(),
        key: "interface".into(),
        value: "en0".into(),
    };
    assert_eq!(driver_requests(&fake), [HostRequest::Change(vec![setting])]);
}

/// A setting is sent once, when its field is committed, not on each key.
/// "Start again" sends `StartDriver` and the stopped driver runs.
#[test]
fn a_committed_setting_sends_driver_setting_and_start_again_starts_a_stopped_driver() {
    let fake = FakeLink::new(show(Vec::new()));
    fake.send_host(report(
        Vec::new(),
        vec![driver(
            "ah-dt",
            "Allen & Heath DT",
            DriverState::Stopped("it exited with status 1".into()),
        )],
    ));
    let stored = DriverSettings {
        name: "ah-dt".into(),
        on: Some(lambda_protocol::PackageHash([1; 32])),
        values: vec![DriverValue {
            key: "interface".into(),
            value: "en0".into(),
        }],
    };
    let (mut ui, painted) = open_setup(&fake, vec![stored], Page::Drivers);
    ui.click(in_row(&painted, "interface", "en0"));
    ui.frames(1);
    ui.key(egui::Key::End);
    ui.type_text("1");
    ui.type_text("2");
    assert_eq!(driver_requests(&fake), [], "typing sends nothing");
    ui.key(egui::Key::Enter);
    let setting = HostChange::DriverSetting {
        name: "ah-dt".into(),
        key: "interface".into(),
        value: "en012".into(),
    };
    assert_eq!(driver_requests(&fake), [HostRequest::Change(vec![setting])]);
    assert_eq!(fake.host_settings().drivers[0].values[0].value, "en012");

    ui.click_text("Start again");
    assert_eq!(
        driver_requests(&fake).last(),
        Some(&HostRequest::StartDriver("ah-dt".into()))
    );
    assert_eq!(fake.drivers()[0].state, DriverState::Running);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Running") && !shows(&painted, "Start again"));
}

/// With no driver installed, the list says where a driver folder goes.
#[test]
fn with_no_driver_the_list_says_where_a_folder_goes() {
    let fake = FakeLink::new(show(Vec::new()));
    fake.send_host(report(Vec::new(), Vec::new()));
    let (_ui, painted) = open_setup(&fake, Vec::new(), Page::Drivers);
    assert!(shows(
        &painted,
        "No driver is installed. To install one, copy its folder into <data directory>/preamp-drivers/."
    ));
    assert!(!shows(&painted, "Turn on"));
}

/// A driver preamp's link picker lists the engine inputs by their patch
/// names and sends the new link. An input that another preamp links to is
/// refused by the engine, and the refusal reads in words.
#[test]
fn the_link_picker_sends_the_link_and_a_taken_input_is_refused_in_words() {
    let fake = FakeLink::new(show(vec![
        dt_preamp(DT, 2, Vec::new()),
        dt_preamp(DT_2, 3, vec![IoChannel(2)]),
    ]));
    let drivers = vec![driver("ah-dt", "Allen & Heath DT", DriverState::Running)];
    fake.send_host(report(
        vec![
            target(dt(2), "DT168 · Input 3", Some(VALUES)),
            target(dt(3), "DT168 · Input 4", Some(VALUES)),
        ],
        drivers,
    ));
    let (mut ui, painted) = open_setup(&fake, Vec::new(), Page::Preamps);
    assert!(shows(&painted, "Allen & Heath DT · DT168 · Input 3"));
    assert!(shows(
        &painted,
        "Link it to the input that carries its audio."
    ));
    let painted = ui.click_text("Not linked");
    in_row(&painted, "In 1", "Kick");
    assert!(
        contains(&painted, "linked to Allen & Heath DT · DT168 · Input 4"),
        "a taken input names its preamp"
    );

    ui.click(find(&painted, "In 3").center());
    let painted = ui.frames(2);
    assert!(
        contains(&painted, "Input 3 is already linked to another preamp"),
        "the refusal reads in words"
    );
    assert!(fake.show().preamp(DT).unwrap().link.is_empty());

    ui.click(find(&painted, "In 1").center());
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::SetPreampLink {
            preamp: DT,
            link: vec![IoChannel(0)],
        }]
    );
}

/// "Move to…" says what the move does before it is done, lists the free
/// targets, and sends `MovePreamp`.
#[test]
fn move_to_says_what_it_does_and_sends_the_move() {
    let fake = FakeLink::new(show(vec![Preamp {
        id: STAGE,
        target: stage(0),
        values: VALUES,
        link: Vec::new(),
    }]));
    fake.send_host(report(
        vec![
            target(stage(0), "Stage 1", None),
            target(stage(1), "Spare 1", Some(VALUES)),
        ],
        Vec::new(),
    ));
    let (mut ui, _) = open_setup(&fake, Vec::new(), Page::Preamps);
    let before = fake.history().len();
    let painted = ui.click_text("Move to…");
    assert!(shows(
        &painted,
        "Lambda then owns the input of the new device and sends gain and pad; 48 V stays as the box has it."
    ));
    assert_eq!(
        fake.history().len(),
        before,
        "opening the picker sends nothing"
    );
    // The picker's row comes before the spare's own row.
    ui.click(find(&painted, "Spare 1").center());
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::MovePreamp {
            preamp: STAGE,
            target: stage(1),
        }]
    );
    assert_eq!(fake.show().preamp(STAGE).unwrap().target, stage(1));
}

/// An input whose offer the host refuses reads its fault and offers no
/// "Add to show": one with a bad offer in the report, and one that only
/// the driver's list of bad offers names.
#[test]
fn an_input_with_a_bad_offer_shows_its_fault_and_cannot_be_added() {
    let fake = FakeLink::new(show(Vec::new()));
    let mut bad = target(dt(2), "DT168 · Input 3", Some(VALUES));
    bad.offer.gain[0].step = 0.0;
    let mut running = driver("ah-dt", "Allen & Heath DT", DriverState::Running);
    running.bad_offers = vec![BadOffer {
        device: "1234".into(),
        input: 4,
        fault: OfferFault::Spans,
    }];
    fake.send_host(report(vec![bad], vec![running]));
    let (_ui, painted) = open_setup(&fake, Vec::new(), Page::Preamps);
    assert!(shows(
        &painted,
        "Its offer has a gain step that is not valid: it takes no value and cannot be added."
    ));
    assert!(shows(&painted, "Allen & Heath DT · 1234 · In 5"));
    assert!(shows(
        &painted,
        "Its offer has more than 8 gain spans: it takes no value and cannot be added."
    ));
    assert!(!shows(&painted, "Add to show"));
}

/// Opens the strip page of `channel`.
fn open_strip(ui: &mut Harness, channel: ChannelId) -> Vec<Painted> {
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(StripRef::Channel(channel));
    view.insert = None;
    ui.open(Screen::Strip)
}

/// A driver preamp linked to Kick's input that the host does not report
/// stays in the show and reads why: its driver is not installed, is off,
/// or does not find the device. When the driver runs and reports it, the
/// part is a normal preamp on the linked channel, with a gain off the
/// offered steps shown as the box reports it.
#[test]
fn a_driver_strip_reads_why_and_works_when_the_driver_runs() {
    let fake = FakeLink::new(show(vec![dt_preamp(DT, 2, vec![IoChannel(0)])]));
    let mut ui = Harness::new(&fake);
    let titled = "Allen & Heath DT · 1234 · In 3";
    for (state, why, name) in [
        (None, "Driver ah-dt is not installed", "ah-dt · 1234 · In 3"),
        (Some(DriverState::Off), "Driver ah-dt is off", titled),
        (
            Some(DriverState::Running),
            "Driver ah-dt does not find 1234",
            titled,
        ),
    ] {
        let drivers = (state.into_iter())
            .map(|state| driver("ah-dt", "Allen & Heath DT", state))
            .collect();
        fake.send_host(report(Vec::new(), drivers));
        let painted = open_strip(&mut ui, KICK);
        for words in [why, name, "gain 40.0 dB, pad out, 48 V off"] {
            assert!(shows(&painted, words), "the part lacks {words:?}");
        }
    }
    let painted = open_strip(&mut ui, VOX);
    assert!(
        shows(
            &painted,
            "No remote preamp: this input has digital trim only."
        ) && !shows(&painted, "gain 40.0 dB, pad out, 48 V off"),
        "Vox is not linked: no preamp rows"
    );

    let reported = PreampValues {
        gain_db: 40.3,
        ..VALUES
    };
    fake.send_host(report(
        vec![target(dt(2), "DT168 · Input 3", Some(reported))],
        vec![driver("ah-dt", "Allen & Heath DT", DriverState::Running)],
    ));
    let painted = open_strip(&mut ui, KICK);
    for words in [
        "Allen & Heath DT · DT168 · Input 3",
        "40.3 dB",
        "Pad",
        "48V",
    ] {
        assert!(shows(&painted, words), "the part lacks {words:?}");
    }
    ui.click(in_row(&painted, "Gain", "+"));
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::SetPreamp {
            preamp: DT,
            value: PreampValue::Gain(41.0),
        }]
    );
}
