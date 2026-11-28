//! The plug-in insert in the UI, against the fake engine: its name on the
//! tiles, the generic page with the plug-in's flags and display texts, and
//! the editor buttons.

mod support;

use lambda_model::{FxId, FxInstance, PluginParamId, Show, StripRef, Width};
use lambda_protocol::{
    ClockReport, CostKind, EditorMode, EditorState, FxMeters, HostReport, HostRequest, InputReport,
    MeterFrame, ParamText, PluginCostLine, PluginLive, PluginRequest, RackReport, RackState,
    RackTime, StoredCost,
};
use lambda_ui::fake::fake_plugins;
use lambda_ui::screens::setup::Section;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, shows};
use support::{VOX, demo_show};

/// The demo show with Glue Compressor in insert 2 of Vox, its own bypass
/// at `bypass`.
fn plugin_show(bypass: f32) -> (Show, FxId) {
    let mut show = demo_show();
    let (plugin, _) = fake_plugins().remove(0);
    let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
    let data = fx.plugin.as_mut().unwrap();
    data.values.0.insert(PluginParamId(6), bypass);
    let id = fx.id;
    show.channels[1].inserts[1] = Some(id);
    show.fx.push(fx);
    (show, id)
}

/// Opens the Strip screen at the plug-in's insert.
fn open_page(fake: &FakeLink) -> (Harness, Vec<Painted>) {
    let mut ui = Harness::new(fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().insert = Some(1);
    let painted = ui.open(Screen::Strip);
    (ui, painted)
}

/// The engine's live state of `fx` in one frame of detail meters.
fn live(fake: &FakeLink, fx: FxId, editor: EditorState, texts: Vec<ParamText>) {
    fake.send_meters(MeterFrame {
        fx: vec![FxMeters {
            fx,
            input: vec![-20.0],
            output: vec![-20.0],
            values: vec![],
            plugin: Some(PluginLive {
                editor,
                texts,
                params: false,
                touched: None,
                unread: Vec::new(),
                refused: None,
            }),
        }],
        ..MeterFrame::default()
    });
}

fn text(id: u32, value: f32, text: &str) -> ParamText {
    ParamText {
        id: PluginParamId(id),
        value,
        text: text.to_owned(),
    }
}

/// Spec: every label of a plug-in insert names the plug-in, not the kind:
/// the strip's insert tile, the insert block and the pop-out title.
#[test]
fn a_plugin_insert_shows_the_plugin_name() {
    let (show, _) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    let (mut ui, painted) = open_page(&fake);
    assert!(
        painted
            .iter()
            .filter(|line| line.text == "Glue Compressor")
            .count()
            >= 2,
        "the block and the page"
    );
    assert!(!shows(&painted, "Plug-in"));
    let mixer = ui.open(Screen::Mixer);
    assert!(shows(&mixer, "Glue Compressor"), "the strip's insert tile");
    assert!(!shows(&mixer, "Plug-in"));
}

/// Spec: the page leaves out a hidden parameter and the plug-in's own
/// bypass, shows the plug-in's display text with the unit, a 1-step
/// parameter as a toggle that reads the plug-in's text, and a read-only
/// one as a value. A note says when the plug-in's own bypass is on.
#[test]
fn the_plugin_page_follows_the_plugins_flags_and_texts() {
    let (show, id) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    let (mut ui, painted) = open_page(&fake);
    assert!(contains(&painted, "Threshold"));
    assert!(!contains(&painted, "Oversampling"), "hidden");
    assert!(!contains(&painted, "The plug-in's own bypass is on."));
    assert!(shows(&painted, "0.50"), "no text yet: the normalized value");
    assert!(shows(&painted, "Off"), "a 1-step parameter is a toggle");

    live(
        &fake,
        id,
        EditorState::None,
        vec![
            text(1, 0.5, "-12.0"),
            text(2, 1.0, "100 %"),
            text(3, 0.0, "Slow"),
            text(5, 0.25, "3.1"),
        ],
    );
    let painted = ui.frames(2);
    for reading in ["-12.0 dB", "100 %", "Slow", "Gain reduction", "3.1 dB"] {
        assert!(shows(&painted, reading), "{reading}");
    }
    assert!(!shows(&painted, "0.50"), "the plug-in's text replaces it");

    ui.click(find(&painted, "Slow").center());
    ui.frames(2);
    let mode = fake
        .show()
        .fx(id)
        .unwrap()
        .plugin
        .as_ref()
        .unwrap()
        .values
        .0[&PluginParamId(3)];
    assert_eq!(mode.to_bits(), 1.0_f32.to_bits(), "the toggle sets it on");

    let (show, _) = plugin_show(1.0);
    let bypassed = FakeLink::new(show);
    let (_, painted) = open_page(&bypassed);
    assert!(contains(&painted, "The plug-in's own bypass is on."));
}

/// Spec: "Open editor" shows only when the engine shows editors and the
/// plug-in has one; it sends the request. While the window is open, "Show
/// editor" and "Close editor" show. A UI on another machine says where the
/// window opens. A double-click on the insert block opens the editor too.
#[test]
fn the_editor_buttons_need_the_capability_and_an_editor() {
    let (show, id) = plugin_show(0.0);
    let fake = FakeLink::new(show.clone());
    let (mut ui, _) = open_page(&fake);
    live(&fake, id, EditorState::Closed, vec![]);
    assert!(!contains(&ui.frames(2), "Open editor"), "no capability");

    let fake = FakeLink::new(show);
    fake.set_editors(Some(EditorMode::Screen));
    let (mut ui, _) = open_page(&fake);
    live(&fake, id, EditorState::None, vec![]);
    assert!(!contains(&ui.frames(2), "Open editor"), "no editor");

    live(&fake, id, EditorState::Closed, vec![]);
    let painted = ui.frames(2);
    assert!(shows(&painted, "The window opens on the engine's screen."));
    ui.click(find(&painted, "Open editor").center());
    ui.frames(2);
    assert_eq!(
        fake.plugin_requests().last(),
        Some(&PluginRequest::OpenEditor(id))
    );

    live(&fake, id, EditorState::Open, vec![]);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Show editor"));
    ui.click(find(&painted, "Close editor").center());
    ui.frames(2);
    assert_eq!(
        fake.plugin_requests().last(),
        Some(&PluginRequest::CloseEditor(id))
    );

    live(
        &fake,
        id,
        EditorState::Failed("The plug-in did not open its window.".into()),
        vec![],
    );
    assert!(shows(&ui.frames(2), "The plug-in did not open its window."));

    // More than egui's triple-click time after the last click.
    // The blocks stand in a column beside the open card: the leftmost
    // `Insert 2` is the block, not the card's.
    let block = (ui.frames(40).iter())
        .filter(|line| line.text == "Insert 2")
        .map(|line| line.rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("the block");
    let before = fake.plugin_requests().len();
    ui.double_click(block);
    assert_eq!(
        fake.plugin_requests()[before..],
        [PluginRequest::OpenEditor(id)]
    );

    let local = FakeLink::new(plugin_show(0.0).0);
    local.set_editors(Some(EditorMode::Screen));
    local.set_local(true);
    let (mut ui, _) = open_page(&local);
    let fx = local.show().channels[1].inserts[1].unwrap();
    live(&local, fx, EditorState::Closed, vec![]);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Open editor"));
    assert!(!shows(&painted, "The window opens on the engine's screen."));
}

/// Spec: beside the latency reserve, the page shows the latency that the
/// rack reports and the latency that it declares (one block of 64 frames
/// and the reserve), in frames and ms; in the warning colour when the
/// report is above the reserve.
#[test]
fn the_plugin_page_shows_the_rack_latency() {
    let (mut show, id) = plugin_show(0.0);
    show.fx.last_mut().unwrap().plugin.as_mut().unwrap().reserve = 32;
    let fake = FakeLink::new(show);
    let report = |latency| HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: vec![RackReport {
            fx: vec![id],
            state: RackState::Running,
            misses: 0,
            faults: 0,
            fallbacks: 0,
            replacements: 0,
            latency,
            runtime: lambda_protocol::RuntimeKind::Linux,
            window_ns: 0,
            time: None,
            unmeasured: Vec::new(),
            costs: Vec::new(),
            need_ns: 0,
        }],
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
    };
    fake.send_host(report(24));
    let (mut ui, painted) = open_page(&fake);
    let line = "Reports 24 frames (0.50 ms) · rack declares 96 frames (2.00 ms)";
    assert!(shows(&painted, line));
    assert!(!contains(&painted, "The report is above the reserve"));
    fake.send_host(report(40));
    assert!(contains(&ui.frames(2), "The report is above the reserve"));
}

/// Spec (architecture section 8.9, "Editors"): a state that the engine
/// did not keep shows on the plug-in page with the reason, so the operator
/// knows that the show has the earlier state.
#[test]
fn the_plugin_page_shows_a_refused_state() {
    use lambda_model::ModelError;
    use lambda_protocol::StateRefusal;

    let (show, id) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    let (mut ui, painted) = open_page(&fake);
    assert!(!contains(&painted, "did not keep"));
    fake.send_meters(MeterFrame {
        fx: vec![FxMeters {
            fx: id,
            input: vec![],
            output: vec![],
            values: vec![],
            plugin: Some(PluginLive {
                editor: EditorState::None,
                texts: vec![],
                params: false,
                touched: None,
                unread: Vec::new(),
                refused: Some(StateRefusal::Invalid(ModelError::PluginStateSize {
                    fx: id,
                    bytes: 20_000_000,
                })),
            }),
        }],
        ..MeterFrame::default()
    });
    let painted = ui.frames(2);
    assert!(contains(&painted, "did not keep the plug-in's last state"));
    assert!(contains(&painted, "20000000"), "the reason gives the size");
}

/// Spec: the page shows the rack's time for a block as a part of its
/// window (99th percentile and peak of the last second), and warns when
/// the peak is above 70 %. A rack of more plug-ins says that the time is
/// the whole rack's. A plug-in with no measured cost is "not measured".
#[test]
fn the_plugin_page_shows_the_rack_time_and_warns_above_70_percent() {
    let (show, id) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    let report = |fx: Vec<FxId>, time: Option<RackTime>| HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: vec![RackReport {
            fx: fx.clone(),
            state: RackState::Running,
            misses: 0,
            faults: 0,
            fallbacks: 0,
            replacements: 0,
            latency: 0,
            runtime: lambda_protocol::RuntimeKind::Linux,
            window_ns: 300_000,
            unmeasured: if time.is_none() {
                vec![fx[0]]
            } else {
                Vec::new()
            },
            time,
            costs: Vec::new(),
            need_ns: 0,
        }],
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
    };
    let warning = "The rack uses more than 70 % of its time";
    let unmeasured = "CPU cost not measured: admission does not count this plug-in's time";
    fake.send_host(report(vec![id], None));
    let (mut ui, painted) = open_page(&fake);
    assert!(shows(
        &painted,
        "Rack time: no block time yet · window 300 µs"
    ));
    assert!(shows(&painted, unmeasured));

    let light = RackTime {
        p99_ns: 150_000,
        max_ns: 180_400,
    };
    fake.send_host(report(vec![id], Some(light)));
    let painted = ui.frames(2);
    assert!(shows(
        &painted,
        "Rack time 150 µs of 300 µs, 50 % · peak 180 µs, 60 %"
    ));
    assert!(!contains(&painted, warning));
    assert!(!shows(&painted, unmeasured));

    let heavy = RackTime {
        p99_ns: 212_000,
        max_ns: 251_000,
    };
    fake.send_host(report(vec![id, FxId::generate()], Some(heavy)));
    let painted = ui.frames(2);
    assert!(shows(
        &painted,
        "Rack time (all 2 plug-ins) 212 µs of 300 µs, 70 % · peak 251 µs, 83 %"
    ));
    assert!(contains(&painted, warning));
}

/// Spec (architecture 8.9, "Plug-in costs"; review of 14 November,
/// findings 2 and 5): the page shows the plug-in's stored costs and their
/// kind. A learned cost is advisory; the page warns when it is above the
/// imported one, and when the rack needs more than its window with it
/// ("measured 450 µs of a 600 µs window"). A plug-in with a learned cost
/// is not "not measured".
#[test]
fn the_plugin_page_shows_the_stored_costs_and_warns_for_a_learned_one() {
    let (show, id) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    fake.send_host(HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: vec![RackReport {
            fx: vec![id],
            state: RackState::Running,
            misses: 0,
            faults: 0,
            fallbacks: 0,
            replacements: 0,
            latency: 0,
            runtime: lambda_protocol::RuntimeKind::Linux,
            window_ns: 600_000,
            time: None,
            unmeasured: vec![id],
            costs: vec![PluginCostLine {
                fx: id,
                imported_ns: Some(300_000),
                foreign: true,
                learned_ns: Some(450_000),
            }],
            need_ns: 662_500,
        }],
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
    });
    let (_ui, painted) = open_page(&fake);
    for line in [
        "Imported cost 300 µs from another machine: admission counts it",
        "Learned cost 450 µs: advisory, admission does not count it",
    ] {
        assert!(shows(&painted, line), "the page lacks {line:?}");
    }
    assert!(contains(
        &painted,
        "This machine measured 450 µs, more than the imported 300 µs"
    ));
    assert!(contains(&painted, "Measured 450 µs of a 600 µs window"));
    assert!(contains(&painted, "needs 663 µs, so it may miss"));
    assert!(!contains(&painted, "CPU cost not measured"));
}

/// Spec (review of 14 November, finding 2): Setup, Engine, Plug-ins lists each
/// stored cost with its kind; "Clear" of a plug-in sends
/// `ClearPluginCosts` with its class ID on the second click, then reads
/// the settings again, and the list is empty after it.
#[test]
fn setup_lists_the_stored_costs_and_clears_them_on_a_second_click() {
    let (show, _) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    let mut settings = fake.host_settings();
    let class = "FA4E0000000000000000000000000001".to_owned();
    settings
        .plugins
        .as_mut()
        .expect("the fake runs plug-ins")
        .costs = vec![StoredCost {
        class_id: class.clone(),
        name: "Glue Compressor".into(),
        version: "1.2.0".into(),
        platform: lambda_model::PluginPlatform::Native,
        block: 64,
        rate: 48_000,
        time_ns: 450_000,
        kind: CostKind::Learned,
        vm: false,
    }];
    fake.set_host_settings(settings);
    let mut ui = support::harness::Harness::new(&fake);
    ui.frames(4);
    ui.open_setup(Section::Engine);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Glue Compressor 1.2.0 · Native"));
    assert!(shows(
        &painted,
        "64 frames, 48000 Hz · 450 µs · learned, advisory"
    ));
    let before = fake.host_requests().len();
    ui.click_text("Clear");
    assert_eq!(fake.host_requests().len(), before, "one click asks");
    ui.click_text("Confirm clear");
    ui.frames(2);
    let sent = fake.host_requests();
    assert_eq!(
        sent[before..],
        [
            HostRequest::ClearPluginCosts(Some(class)),
            HostRequest::Read
        ]
    );
    let painted = ui.frames(2);
    assert!(contains(&painted, "None stored"));
}

/// B1, B2, B6: a rack in fallback shows its state and counters on the
/// plug-in page, marks its strip slot "Fallback", and raises a banner
/// notice; a VM rack notes where its window opens; VM failure and a
/// stopped preamp driver also raise notices.
#[test]
fn fallback_rack_and_host_faults_show_on_page_slot_and_banners() {
    let (show, fx) = plugin_show(0.0);
    let fake = FakeLink::new(show);
    let report = HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: vec![RackReport {
            fx: vec![fx],
            state: RackState::Fallback(lambda_protocol::RackFault::Switch),
            misses: 2,
            faults: 1,
            fallbacks: 1,
            replacements: 1,
            latency: 0,
            runtime: lambda_protocol::RuntimeKind::Vm,
            window_ns: 1_333_333,
            time: None,
            unmeasured: Vec::new(),
            costs: Vec::new(),
            need_ns: 0,
        }],
        redundancy: None,
        devices: None,
        vm: Some(lambda_protocol::VmReport {
            state: lambda_protocol::VmState::Failed,
            ports: 2,
            dead_ports: vec![1],
            update_needed: false,
            installing: false,
        }),
        preamps: Vec::new(),
        compensation: None,
        renderers: Vec::new(),
        drivers: vec![lambda_protocol::DriverReport {
            name: "example".into(),
            title: "Example Preamps".into(),
            version: "1.0".into(),
            state: lambda_protocol::DriverState::Stopped("driver crashed".into()),
            dropped: 0,
            off_offer: 0,
            starts: 2,
            bad_offers: Vec::new(),
            settings: Vec::new(),
        }],
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    };
    fake.send_host(report);
    let (mut ui, _) = open_page(&fake);
    ui.ctx.enable_accesskit();
    let painted = ui.frames(2);
    assert!(shows(&painted, "Fallback"));
    assert!(contains(&painted, "slot switch did not finish"));
    // The counters are the warning mark beside the state; where the
    // window opens is in the title's description.
    let described = |words: &str| (ui.described.iter()).any(|text| text.contains(words));
    assert!(described(
        "2 misses · 1 faults · 1 fallbacks · 1 replacements"
    ));
    assert!(described("VM screen in Setup"));
    assert!(!contains(&painted, "VM screen in Setup"), "no row says it");
    // The Strip screen keeps one notice row ("N more" lists the others);
    // another screen shows every banner.
    let painted = ui.open(Screen::Meters);
    assert!(contains(&painted, "The Windows VM failed"));
    assert!(contains(&painted, "Example Preamps stopped"));
}
