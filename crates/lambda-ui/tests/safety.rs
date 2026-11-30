//! Settings safety (`docs/ui-design.md`, §4). Every destructive action
//! takes two taps: the first changes nothing and shows the second step;
//! the second acts. One test for each action that acted on one tap before;
//! Restart VM and Reset pairing are in `ui.rs`, with their screens. The
//! Tunnel switch keeps the paths, and a press on a disabled control says
//! why it does not act.

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use lambda_model::{
    Gang, GangId, LinkSet, LoudnessTap, MainColumn, MeterTap, MidiAction, MidiBinding, MidiChannel,
    MidiMap, MidiMessage, MidiPattern, Preamp, PreampId, PreampTarget, PreampValues, StripRef, U7,
};
use lambda_protocol::{HostChange, HostRequest, RecButton, SurfaceSettings, SurfaceUnit};
use lambda_ui::screens::personal::SendGroup;
use lambda_ui::screens::setup::Section;
use lambda_ui::{FakeLink, LambdaApp, Overlay, Screen};
use support::harness::{Harness, shows};
use support::{FakeConnector, FakeNetwork, KICK, MAIN, MON, VOX, demo_show};

/// Clicks `label`: nothing changes and `confirm` shows. Clicks `confirm`:
/// `acted` holds.
fn two_taps(ui: &mut Harness, label: &str, confirm: &str, acted: impl Fn(&mut Harness) -> bool) {
    let painted = ui.click_text(label);
    assert!(!acted(ui), "{label}: one click changes nothing");
    assert!(shows(&painted, confirm), "{label}: the second step shows");
    ui.click_text(confirm);
    assert!(acted(ui), "{label}: the second click acts");
}

/// A preamp on `target` at its defaults.
fn preamp(id: u128, device: &str) -> Preamp {
    Preamp {
        id: PreampId(uuid::Uuid::from_u128(id)),
        target: PreampTarget::Local {
            device: device.into(),
            input: 0,
        },
        values: PreampValues::default(),
        link: Vec::new(),
    }
}

/// "Remove from show" of a preamp that no backend knows, with what it does
/// before the first tap.
#[test]
fn remove_from_show_takes_two_taps() {
    let mut show = demo_show();
    show.preamps.push(preamp(0xa1, "spare"));
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open_setup(Section::Audio);
    assert!(shows(
        &painted,
        "Its scenes forget it, and this engine stops changing it. The device keeps its gain."
    ));
    two_taps(&mut ui, "Remove from show", "Confirm remove", |_| {
        fake.show().preamps.is_empty()
    });
}

/// "Remove surface", with what it does before the first tap.
#[test]
fn remove_surface_takes_two_taps() {
    let fake = FakeLink::new(demo_show());
    let mut settings = fake.host_settings();
    settings.surface = Some(SurfaceSettings {
        units: vec![SurfaceUnit {
            input: "X-Touch".into(),
            output: "X-Touch".into(),
            extender: false,
        }],
        rec: RecButton::Off,
    });
    fake.set_host_settings(settings);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.size = egui::Vec2::new(1920.0, 3000.0);
    let painted = ui.open_setup(Section::Control);
    assert!(shows(
        &painted,
        "The faders, keys and lamps of the surface stop. The show does not change."
    ));
    two_taps(&mut ui, "Remove surface", "Confirm remove", |_| {
        fake.host_requests().last() == Some(&HostRequest::Change(vec![HostChange::Surface(None)]))
    });
}

/// The extender's Remove in the surface draft.
#[test]
fn remove_extender_takes_two_taps() {
    let fake = FakeLink::new(demo_show());
    let mut settings = fake.host_settings();
    let unit = |name: &str, extender| SurfaceUnit {
        input: name.into(),
        output: name.into(),
        extender,
    };
    settings.surface = Some(SurfaceSettings {
        units: vec![unit("X-Touch", false), unit("X-Touch Ext", true)],
        rec: RecButton::Off,
    });
    fake.set_host_settings(settings);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open_setup(Section::Control);
    two_taps(&mut ui, "Remove", "Confirm remove", |ui| {
        !shows(&ui.frames(2), "2 · Extender")
    });
}

/// The Remove of a MIDI map binding.
#[test]
fn remove_binding_takes_two_taps() {
    let mut show = demo_show();
    show.midi = MidiMap(vec![MidiBinding {
        pattern: MidiPattern {
            channel: MidiChannel::new(0).expect("channel 1"),
            message: MidiMessage::ControlChange(U7::new(7).expect("a CC number")),
        },
        action: MidiAction::ClearSolo,
    }]);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open_setup(Section::Control);
    two_taps(&mut ui, "Remove", "Confirm remove", |_| {
        fake.show().midi.0.is_empty()
    });
}

/// Forget of a saved engine on Connect.
#[test]
fn forget_takes_two_taps() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let forgotten = Rc::new(RefCell::new(Vec::new()));
    let app = LambdaApp::new(&ui.ctx, Box::new(fake.clone()), None);
    ui.app = app.with_connector(Box::new(FakeConnector(fake.clone(), forgotten.clone())));
    ui.frames(4);
    ui.open(Screen::Connect);
    two_taps(&mut ui, "Forget", "Confirm forget", |_| {
        *forgotten.borrow() == ["10.0.0.9:5190"]
    });
}

/// The Remove of a gang member.
#[test]
fn remove_gang_member_takes_two_taps() {
    let gang = GangId(uuid::Uuid::from_u128(0xb1));
    let mut show = demo_show();
    show.gangs.push(Gang {
        id: gang,
        name: "Toms".into(),
        colour: lambda_model::Colour::default(),
        members: vec![KICK, VOX],
        links: LinkSet::default(),
        suspended: false,
    });
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().overlay = Some((Overlay::Gang(gang), egui::Pos2::new(300.0, 140.0)));
    ui.frames(4);
    two_taps(&mut ui, "Remove", "Confirm remove", |_| {
        fake.show().gangs[0].members == [VOX]
    });
}

/// The Remove of a network route.
#[test]
fn remove_route_takes_two_taps() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let network = FakeNetwork::new();
    let requests = network.requests.clone();
    let app = LambdaApp::new(&ui.ctx, Box::new(fake.clone()), None);
    ui.app = app.with_network(Box::new(network));
    ui.frames(4);
    ui.open(Screen::Network);
    two_taps(&mut ui, "Remove", "Confirm remove", |_| {
        requests.borrow().len() == 1
    });
}

/// "Remove column" of a main column.
#[test]
fn remove_main_column_takes_two_taps() {
    let mut show = demo_show();
    show.layers.main = Some(vec![MainColumn::Bus(MAIN), MainColumn::Cue]);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let main = Overlay::MainColumn {
        column: 1,
        add: false,
    };
    ui.app.view_mut().overlay = Some((main, egui::Pos2::new(300.0, 140.0)));
    ui.frames(4);
    two_taps(&mut ui, "Remove column", "Confirm remove", |_| {
        fake.show().layers.main == Some(vec![MainColumn::Bus(MAIN)])
    });
}

/// The Remove of a loudness meter on Meters.
#[test]
fn remove_loudness_meter_takes_two_taps() {
    let mut show = demo_show();
    show.loudness.taps.push(LoudnessTap {
        strip: StripRef::Bus(MAIN),
        tap: MeterTap::PostFader,
    });
    let fake = FakeLink::new(show);
    fake.set_loudness(Some(lambda_protocol::LoudnessSupport {
        taps: 4,
        goniometer_pairs: 256,
    }));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Meters);
    two_taps(&mut ui, "Remove", "Confirm remove", |_| {
        fake.show().loudness.taps.is_empty()
    });
}

/// The Remove of a personal mix group, which stays on this client.
#[test]
fn remove_send_group_takes_two_taps() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    fake.set_access(lambda_protocol::Access::Mix(vec![MON]));
    let view = ui.app.view_mut();
    view.personal.groups = vec![SendGroup {
        name: "Drums".into(),
        members: vec![StripRef::Channel(KICK)],
    }];
    view.overlay = Some((Overlay::SendGroups, egui::Pos2::new(300.0, 140.0)));
    ui.frames(4);
    two_taps(&mut ui, "Remove", "Confirm remove", |ui| {
        ui.app.view_mut().personal.groups.is_empty()
    });
}

/// Tunnel's Off sends what an empty path A sent (no path), and keeps the
/// typed paths in the UI: On brings them back, and Apply sends them again.
#[test]
fn tunnel_off_keeps_the_paths_for_on() {
    let fake = FakeLink::new(demo_show());
    let mut settings = fake.host_settings();
    settings.tunnel_interfaces = vec!["10.0.0.2/24".into(), "10.0.1.2/24".into()];
    fake.set_host_settings(settings);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open_setup(Section::Audio);
    assert!(shows(&painted, "10.0.0.2/24"));
    let apply = |ui: &mut Harness| {
        let painted = ui.click_text("Apply");
        if shows(&painted, "Confirm apply") {
            ui.click_text("Confirm apply");
        }
    };
    let painted = ui.click_text("Off");
    assert!(!shows(&painted, "10.0.0.2/24"), "Off hides the paths");
    apply(&mut ui);
    assert_eq!(
        fake.host_requests().last(),
        Some(&HostRequest::Change(vec![HostChange::TunnelInterfaces(
            Vec::new()
        )])),
        "Off sends no path, as an empty path A did"
    );
    assert!(fake.host_settings().tunnel_interfaces.is_empty());
    let painted = ui.click_text("On");
    assert!(shows(&painted, "10.0.0.2/24") && shows(&painted, "10.0.1.2/24"));
    apply(&mut ui);
    assert_eq!(
        fake.host_settings().tunnel_interfaces,
        ["10.0.0.2/24", "10.0.1.2/24"]
    );
}

/// A press on a disabled control shows its reason as a line for a few
/// seconds: Import… without a file link.
#[test]
fn a_press_on_a_disabled_control_says_why() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let why = "This app cannot reach files on this device";
    let painted = ui.open_setup(Section::Show);
    assert!(!shows(&painted, why));
    let painted = ui.click_text("Import…");
    assert!(shows(&painted, why), "the press says why");
    ui.time += 5.0;
    assert!(!shows(&ui.frames(2), why), "the line goes");
}
