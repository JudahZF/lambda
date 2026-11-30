//! The UI follows this client's access and the surface lock. Headless,
//! against the fake engine.

mod support;

use egui::accesskit::Role;
use egui::{Event, Vec2};
use lambda_protocol::Access;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, shows};
use support::{MON, demo_show};

/// A client that only views says so, and a click on a control sends
/// nothing: the controls follow the access that the server gave.
#[test]
fn a_view_client_shows_view_only_and_sends_no_change() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    fake.set_access(Access::View);
    let painted = ui.frames(3);
    assert!(shows(&painted, "View only"), "the banner says it");
    assert!(!shows(&painted, "Hide"), "and cannot be put away");
    let before = fake.history().len();
    ui.click_text("Mute");
    assert_eq!(
        fake.history().len(),
        before,
        "a view client changes nothing"
    );
}

/// While the surface is locked, "Locked" shows and a click changes
/// nothing; the PIN unlocks it, and the controls work again.
#[test]
fn a_locked_surface_takes_no_input_until_its_pin() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let surface = &mut ui.app.view_mut().surface;
    surface.draft = "1234".into();
    surface.lock();
    let painted = ui.frames(2);
    assert!(shows(&painted, "This screen is locked"));
    let before = fake.history().len();
    ui.click_text("Mute");
    assert_eq!(fake.history().len(), before, "the lock takes the click");
    ui.type_text("1234");
    ui.click_text("Unlock");
    assert!(!ui.app.view_mut().surface.is_locked());
    ui.click_text("Mute");
    assert_eq!(fake.history().len(), before + 1, "the controls work again");
}

/// A mix client gets its personal mix only: every
/// control that it paints, clicked or dragged, sends nothing that its
/// access refuses, and the mix still works (a send level or the master).
#[test]
fn every_control_of_a_mix_client_sends_only_what_its_access_allows() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.frames(4);
    fake.set_access(Access::Mix(vec![MON]));
    let painted = ui.frames(4);
    for absent in ["Setup", "Patch", "Scenes", "Copy", "Add bus", "PFL"] {
        assert!(!shows(&painted, absent), "a mix client has no {absent}");
    }
    let controls: Vec<(Role, egui::Rect)> = (ui.widgets.iter())
        .filter(|(role, ..)| {
            matches!(
                role,
                Role::Button | Role::CheckBox | Role::Slider | Role::ComboBox | Role::TextInput
            )
        })
        .map(|(role, _, rect)| (*role, *rect))
        .collect();
    assert!(controls.len() > 3, "the mix has controls: {controls:?}");
    let before = fake.history().len();
    for (role, rect) in controls {
        ui.app.view_mut().screen = Screen::Mixer;
        ui.frames(2);
        let at = rect.center();
        if role == Role::Slider {
            ui.drag(at, at - Vec2::new(0.0, 30.0), 4, false);
        } else {
            ui.click(at);
        }
        ui.frame(vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        ui.frames(2);
        assert_eq!(
            fake.refused(),
            [],
            "a control at {at:?} sent a refused request"
        );
    }
    assert!(fake.history().len() > before, "the mix's own controls work");
}

/// A group of the personal mix moves the sends of its members by the same
/// amount in dB, and a member with no send to the mix gets none: the group
/// sends only the requests that its single faders could.
#[test]
fn a_personal_group_moves_its_members_sends_by_the_same_amount() {
    use lambda_model::{BusSend, StripRef, Tap};
    use lambda_ui::screens::personal::SendGroup;
    use support::{KEYS, KICK, VOX};
    let mut show = demo_show();
    let level = |show: &lambda_model::Show, channel| {
        (show.channels.iter())
            .find(|strip| strip.id == channel)
            .and_then(|strip| strip.sends.iter().find(|send| send.bus == MON))
            .map(|send| send.level_db)
    };
    show.channels[0].sends[1].level_db = -10.0;
    let mut vox = BusSend::new(MON, Tap::PreFader);
    vox.level_db = -20.0;
    show.channels[1].sends.push(vox);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.frames(4);
    fake.set_access(Access::Mix(vec![MON]));
    ui.app.view_mut().personal.groups = vec![SendGroup {
        name: "Band".into(),
        members: [KICK, VOX, KEYS].map(StripRef::Channel).to_vec(),
    }];
    let painted = ui.frames(4);
    assert!(shows(&painted, "Band"), "the group is the first page");
    let fader = (ui.widgets.iter())
        .filter(|(role, label, _)| *role == Role::Slider && label == "Fader")
        .map(|(.., rect)| *rect)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the group has a fader");
    let at = fader.center();
    ui.drag(at, at - Vec2::new(0.0, 40.0), 4, false);
    ui.frames(2);
    let show = fake.show();
    let (kick, vox) = (level(&show, KICK).unwrap(), level(&show, VOX).unwrap());
    assert!(kick > -10.0, "the group fader moved Kick: {kick}");
    assert!(
        ((kick + 10.0) - (vox + 20.0)).abs() < 0.01,
        "both moved by the same amount: {kick} and {vox}"
    );
    assert_eq!(level(&show, KEYS), None, "Keys had no send and has none");
    // Each move is one change that sets both members together.
    let both = |sets: &[lambda_model::ParamSet]| sets.len() == 2;
    assert!(
        (fake.history().iter()).all(|delta| match &delta.change {
            lambda_model::Change::Sets(sets) => both(sets),
            _ => true,
        }),
        "one set per group move"
    );
    // All the way down: the group stops where its quietest member is at
    // the link floor, so nothing goes to Off and the balance stays; the
    // thumb and its reading stop there too while the finger is down.
    let bottom = egui::Pos2::new(at.x, fader.bottom() + 200.0);
    ui.drag(at, bottom, 6, true);
    let held = ui.frames(2);
    let reading_off = (held.iter()).any(|line| {
        line.text == "Off"
            && line.rect.center().x > fader.left()
            && line.rect.center().x < fader.right() + 80.0
    });
    assert!(!reading_off, "the group reads a level, not Off");
    ui.release(bottom);
    ui.frames(2);
    let show = fake.show();
    assert_eq!(level(&show, VOX), Some(lambda_model::LINK_FLOOR_DB));
    ui.drag(at, at - Vec2::new(0.0, 40.0), 4, false);
    ui.frames(2);
    let show = fake.show();
    let (kick, vox) = (level(&show, KICK).unwrap(), level(&show, VOX).unwrap());
    assert!(
        (kick - vox - 10.0).abs() < 0.01,
        "Kick is 10 dB over Vox again: {kick} and {vox}"
    );
    assert_eq!(fake.refused(), []);
}

/// A group member under the link floor stays where it is when the group
/// moves: the request names it with the level it has, so a console gang
/// that links sends cannot move it (the engine fans out only to targets
/// that the request leaves out).
#[test]
fn a_group_member_under_the_floor_is_named_at_its_level() {
    use lambda_model::{ParamRef, ParamSet, ParamValue, SendParam, StripRef, Tap};
    use lambda_ui::screens::personal::SendGroup;
    use support::{KICK, VOX};
    let mut show = demo_show();
    show.channels[0].sends[1].level_db = -10.0;
    let mut vox = lambda_model::BusSend::new(MON, Tap::PreFader);
    vox.level_db = -90.0;
    show.channels[1].sends.push(vox);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.frames(4);
    fake.set_access(Access::Mix(vec![MON]));
    ui.app.view_mut().personal.groups = vec![SendGroup {
        name: "Band".into(),
        members: [KICK, VOX].map(StripRef::Channel).to_vec(),
    }];
    ui.frames(4);
    let fader = (ui.widgets.iter())
        .filter(|(role, label, _)| *role == Role::Slider && label == "Fader")
        .map(|(.., rect)| *rect)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the group has a fader");
    let at = fader.center();
    ui.drag(at, at + Vec2::new(0.0, 40.0), 4, false);
    ui.frames(2);
    let vox_at_its_level = ParamSet {
        target: ParamRef::Send {
            from: StripRef::Channel(VOX),
            to: MON,
            param: SendParam::Level,
        },
        value: ParamValue::Number(-90.0),
        ramp: None,
    };
    let moves: Vec<_> = (fake.history().iter())
        .filter_map(|delta| match &delta.change {
            lambda_model::Change::Sets(sets) => Some(sets.clone()),
            _ => None,
        })
        .collect();
    assert!(!moves.is_empty(), "the group moved");
    assert!(
        moves.iter().all(|sets| sets.contains(&vox_at_its_level)),
        "each move names Vox at -90: {moves:?}"
    );
}

/// A musician's mix client gets none of the operator's notices: not the
/// host program's (here the network's) and not the engine's.
#[test]
fn a_mix_client_gets_no_operator_notice() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.host.notices.push(lambda_ui::HostNotice {
        level: lambda_ui::NoticeLevel::Warn,
        title: "Network",
        message: "The secondary link is down.".into(),
        actions: Vec::new(),
    });
    let painted = ui.frames(4);
    assert!(shows(&painted, "Network"), "the operator sees it");
    fake.set_access(Access::Mix(vec![MON]));
    let painted = ui.frames(4);
    assert!(!shows(&painted, "Network"), "a mix client does not");
}

/// Lock is two taps from every screen: Screen in the top bar, then "Lock
/// this screen". The Screen panel holds the PIN of the next lock too.
#[test]
fn lock_is_two_taps_from_every_screen() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::desktop(&fake);
    ui.frames(4);
    for screen in Screen::ALL {
        ui.open(screen);
        ui.click_text("Screen");
        ui.click_text("Lock this screen");
        assert!(
            ui.app.view_mut().surface.is_locked(),
            "{screen:?}: Screen, then Lock locks"
        );
        ui.app.view_mut().surface.locked = None;
    }
    ui.click_text("Screen");
    let painted = ui.click_text("Set a PIN…");
    assert!(shows(&painted, "Set"), "the PIN pad of the next lock");
}
