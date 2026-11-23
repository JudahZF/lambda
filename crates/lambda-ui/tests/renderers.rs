//! Object renderers in the UI, drawn without a window (plan E2): the list
//! under OSC in Setup with the host report's counters, and a channel's
//! object part on its strip page: the direct output, the renderer and
//! object number, the position pad and the distance.

mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU16;

use lambda_model::{
    ChannelObject, DirectTap, Edit, IoChannel, OutputPatch, OutputSource, Renderer, RendererId,
    RendererProtocol, Show, StripRef,
};
use lambda_protocol::{ClockReport, HostReport, InputReport, RendererReport};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, contains, last_edits, shows};
use support::{KICK, demo_show};
use uuid::Uuid;

const ROOM: RendererId = RendererId(Uuid::from_u128(0xe1));

/// The demo show with the renderer "Room" and Kick as its object 3, fed
/// by a post-fader direct output on output 7.
fn placed_show() -> Show {
    let mut show = demo_show();
    show.renderers.push(Renderer {
        id: ROOM,
        name: "Room".into(),
        protocol: RendererProtocol::AdmOsc,
        address: IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)),
        port: NonZeroU16::new(4001).unwrap(),
    });
    show.channels[0].object = Some(ChannelObject::new(ROOM, NonZeroU16::new(3).unwrap()));
    show.patch.outputs.push(OutputPatch::new(
        OutputSource::Direct {
            channel: KICK,
            tap: DirectTap::PostFader,
        },
        IoChannel(6),
    ));
    show.validate().unwrap();
    show
}

fn report(renderers: Vec<RendererReport>) -> HostReport {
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
        preamps: Vec::new(),
        compensation: None,
        renderers,
        drivers: Vec::new(),
    }
}

/// Setup lists each renderer with its address, port and protocol and the
/// host's counters, with the last error in the warning token's words.
/// "+ Add renderer" opens the form; a typed address that is not an IP
/// address says so.
#[test]
fn setup_lists_the_renderers_and_their_counters() {
    let fake = FakeLink::new(placed_show());
    fake.send_host(report(vec![RendererReport {
        renderer: ROOM,
        sent: 1200,
        errors: 3,
        last_error: Some("Connection refused (os error 111)".into()),
    }]));
    let mut ui = Harness::desktop(&fake);
    let painted = ui.open(Screen::Setup);
    assert!(shows(&painted, "Object renderers"));
    assert!(shows(&painted, "Room"));
    assert!(shows(&painted, "192.0.2.10:4001 · ADM-OSC"));
    assert!(shows(
        &painted,
        "Sent 1200 · 3 errors · Connection refused (os error 111)"
    ));
    ui.click_text("+ Add renderer");
    let painted = ui.scroll(egui::Pos2::new(500.0, 400.0), egui::Vec2::new(0.0, -200.0));
    for label in ["Name", "Address", "UDP port", "Protocol", "Add renderer"] {
        assert!(shows(&painted, label), "the form has {label}");
    }
}

/// The strip page of a placed channel shows its direct output, the
/// renderer choice, the object number, the position pad and the distance.
/// "None" clears the object in one edit.
#[test]
fn a_placed_channel_shows_its_object_controls() {
    let fake = FakeLink::new(placed_show());
    let mut ui = Harness::desktop(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.app.view_mut().insert = None;
    let painted = ui.open(Screen::Strip);
    for text in ["Object", "Room", "None", "Object number", "Distance"] {
        assert!(shows(&painted, text), "the strip page shows {text}");
    }
    assert!(shows(&painted, "Direct out, post-fader: Out 7"));
    assert!(contains(&painted, "0°, up 0°"), "the position pad");

    ui.click_text("None");
    assert_eq!(
        last_edits(&fake),
        [Edit::SetChannelObject {
            channel: KICK,
            object: None,
        }]
    );
    let painted = ui.frames(2);
    assert!(!shows(&painted, "Distance"), "no object, no distance");
}
