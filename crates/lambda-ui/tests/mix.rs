//! Mix mode: a bus or a channel on the faders, the sources of a bus on its
//! strip page, and Add bus with an effect. Headless, against the fake
//! engine.

mod support;

use egui::{Event, Pos2, Vec2};
use lambda_model::{
    BusPreset, BusSend, Change, ChannelParam, Edit, FxKind, LayerSize, ParamRef, SendParam,
    StripRef, Tap,
};
use lambda_protocol::{
    Accepted, Delta, DspLoad, EngineHello, EngineId, EngineMessage, PROTOCOL_VERSION, RequestId,
    Response, Revision, RunId, Subscribed,
};
use lambda_ui::{FakeLink, Mirror, Pending, Screen};
use support::harness::{Harness, Painted, find, last_edits, shows};
use support::{KICK, MAIN, MON, VERB, VOX, demo_show};
use uuid::Uuid;

/// A point on each labelled fader's travel, left to right: over its lowest
/// mark.
fn faders(painted: &[Painted]) -> Vec<Pos2> {
    let mut points: Vec<Pos2> = painted
        .iter()
        .filter(|line| line.text == "-60")
        .map(|line| Pos2::new(line.rect.right() + 12.0, line.rect.center().y - 20.0))
        .collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x));
    points
}

/// The parameters that the fake set after its first `from` deltas.
fn targets_since(fake: &FakeLink, from: usize) -> Vec<ParamRef> {
    fake.history()[from..]
        .iter()
        .flat_map(|delta| match &delta.change {
            Change::Sets(sets) => sets.iter().map(|set| set.target).collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// The `AddSend` edits that the fake committed.
fn add_sends(fake: &FakeLink) -> Vec<(StripRef, BusSend)> {
    fake.history()
        .iter()
        .flat_map(|delta| match &delta.change {
            Change::Edits(edits) => edits.clone(),
            _ => Vec::new(),
        })
        .filter_map(|edit| match edit {
            Edit::AddSend { from, send } => Some((from, send)),
            _ => None,
        })
        .collect()
}

fn level(from: StripRef, to: lambda_model::BusId) -> ParamRef {
    ParamRef::Send {
        from,
        to,
        param: SendParam::Level,
    }
}

fn escape(ui: &mut Harness) {
    ui.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
}

/// Mix on a bus names the mix in the top bar, and the channel faders set
/// the sends to that bus, not the channel faders.
#[test]
fn mix_on_a_bus_puts_its_sends_on_the_faders() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    // The fixture's Mon bus has its preset's name.
    assert!(shows(&painted, "Mix · Aux"), "the top bar names the mix");
    assert!(shows(&painted, "send"), "Kick sends to Mon");
    assert!(shows(&painted, "no send"), "Vox does not");
    let name_bar = |text: &str| {
        painted
            .iter()
            .any(|line| line.text == text && line.rect.top() > 850.0)
    };
    // The tile shows the send level; its tap chip only when both fit beside
    // the Mix chip (the column shows the tap).
    assert!(
        name_bar("0.0") && name_bar("No send"),
        "the tiles show the send state"
    );

    let fader_db = fake.show().channels[0].fader_db;
    let before = fake.history().len();
    let kick = faders(&painted)[0];
    ui.drag(kick, kick + Vec2::new(0.0, 60.0), 6, false);
    ui.frames(2);
    let show = fake.show();
    assert!(show.channels[0].sends[1].level_db < 0.0, "the send moved");
    assert_eq!(show.channels[0].fader_db.to_bits(), fader_db.to_bits());
    let targets = targets_since(&fake, before);
    assert!(!targets.is_empty());
    assert!(
        targets
            .iter()
            .all(|target| *target == level(StripRef::Channel(KICK), MON)),
        "only the send level: {targets:?}"
    );
}

/// A fader with no send does nothing: "+ Send" in the place of On adds
/// the send once, at the bus's default tap and at Off. The engine's
/// answer comes late here: meanwhile the control reads "Adding…", and the
/// fader stays inert until the show holds the send.
#[test]
fn plus_send_adds_the_send_once_and_a_drag_keeps_the_level() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    let [_, vox, keys, ..] = faders(&painted)[..] else {
        panic!("the channels show faders");
    };
    ui.click(keys);
    ui.frames(2);
    assert!(add_sends(&fake).is_empty(), "a click adds nothing");
    let to = vox - Vec2::new(0.0, 200.0);
    ui.drag(vox, to, 12, false);
    ui.frames(2);
    assert!(
        add_sends(&fake).is_empty(),
        "a drag on a missing send adds nothing"
    );
    // Its reading does not open a typed level with Reset either.
    let off = (painted.iter())
        .filter(|line| line.text == "Off")
        .min_by(|a, b| {
            (a.rect.center().x - vox.x)
                .abs()
                .total_cmp(&(b.rect.center().x - vox.x).abs())
        })
        .map(|line| line.rect.center())
        .expect("Vox reads Off");
    let resets = |painted: &[Painted]| painted.iter().filter(|line| line.text == "Reset").count();
    let before = resets(&ui.frames(1));
    ui.click(off);
    let typed = ui.frames(2);
    assert_eq!(resets(&typed), before, "no typed level on a missing send");
    let plus = (painted.iter())
        .filter(|line| line.text == "+ Send")
        .min_by(|a, b| {
            (a.rect.center().x - vox.x)
                .abs()
                .total_cmp(&(b.rect.center().x - vox.x).abs())
        })
        .map(|line| line.rect.center())
        .expect("Vox shows + Send");
    fake.hold(true);
    ui.click(plus);
    let waiting = ui.frames(2);
    assert!(shows(&waiting, "Adding…"), "the add waits");
    ui.drag(vox, to, 12, false);
    ui.frames(2);
    let adds = add_sends(&fake);
    assert_eq!(adds.len(), 1, "one AddSend; the drag adds nothing");
    let (from, added) = adds[0];
    assert_eq!(from, StripRef::Channel(VOX));
    assert_eq!(added.bus, MON);
    assert_eq!(added.tap, BusPreset::Aux.default_tap());
    fake.hold(false);
    ui.frames(3);
    let level = (fake.show().channels[1].sends.iter())
        .find(|send| send.bus == MON)
        .map(|send| send.level_db);
    assert_eq!(level, Some(f32::NEG_INFINITY), "the send arrives at Off");
}

/// The mirror counts a transaction as in flight until the show holds it:
/// while it waits for its response, and after the engine accepts it until
/// its delta comes. So the UI does not send an edit twice in that gap.
#[test]
fn the_mirror_keeps_accepted_edits_in_flight_until_their_delta() {
    let mut mirror = Mirror::default();
    let hello = EngineHello {
        version: PROTOCOL_VERSION,
        engine: EngineId(Uuid::from_u128(9)),
        run: RunId::generate(),
    };
    mirror.receive(EngineMessage::Hello(hello), 0.0);
    mirror.sent(RequestId(1), Pending::Subscribe);
    let subscribed = Response::Subscribed(Subscribed {
        revision: Revision(0),
        snapshot: Some(Box::new(demo_show())),
        recall: None,
    });
    mirror.receive(
        EngineMessage::Response(RequestId(1), Box::new(subscribed)),
        0.0,
    );
    let edit = Edit::AddSend {
        from: StripRef::Channel(VOX),
        send: BusSend::new(MON, Tap::PreFader),
    };
    mirror.sent(RequestId(2), Pending::Transaction(vec![edit.clone()]));
    assert_eq!(mirror.in_flight().collect::<Vec<_>>(), [&edit]);
    let accepted = Response::Accepted(Accepted {
        revision: Revision(1),
        load: DspLoad {
            used_ns: 0,
            budget_ns: 1,
        },
        latency: 0,
    });
    mirror.receive(
        EngineMessage::Response(RequestId(2), Box::new(accepted)),
        0.0,
    );
    assert_eq!(
        mirror.in_flight().collect::<Vec<_>>(),
        [&edit],
        "accepted, not in the show yet"
    );
    let delta = Delta {
        revision: Revision(1),
        change: Change::Edits(vec![edit]),
        recall: None,
    };
    mirror.receive(EngineMessage::Delta(delta), 0.0);
    assert_eq!(mirror.in_flight().count(), 0);
}

/// A narrow column (16 columns) keeps On and Pre, a row each, and leaves
/// Remove to the strip page and the bus page.
#[test]
fn a_narrow_column_keeps_on_and_pre_and_leaves_out_remove() {
    let mut show = demo_show();
    show.layers.size = LayerSize::ALL[2];
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    let layer = |text: &str| {
        painted
            .iter()
            .filter(|line| {
                line.text == text && line.rect.left() < 1350.0 && line.rect.top() < 840.0
            })
            .count()
    };
    // Two channels have no send to Mon: they show "+ Send" in the place
    // of On.
    assert_eq!(
        (layer("On") + layer("+ Send"), layer("Pre")),
        (3, 3),
        "each channel has them"
    );
    assert_eq!(layer("Remove"), 0);
}

/// In the mix of an FX return, the main bus that the return feeds is dim
/// and has no send controls: a send to the return would make a loop.
#[test]
fn a_bus_that_would_make_a_loop_offers_no_send() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(VERB));
    let painted = ui.frames(2);
    // The main section starts at the right, two 112 px columns in.
    let main_section = |line: &&Painted| line.rect.left() > 1350.0 && line.rect.top() < 840.0;
    assert!(
        painted
            .iter()
            .filter(main_section)
            .any(|line| line.text == "No send"),
        "the main bus says it has no send"
    );
    assert!(
        !painted
            .iter()
            .filter(main_section)
            .any(|line| line.text == "On" || line.text == "Pre"),
        "and offers no send controls"
    );
    assert!(shows(&painted, "On"), "the channels offer theirs");
}

/// Mix on a channel (its column's Mix) puts its sends on the bus faders:
/// the main bus fader sets the channel's send to it.
#[test]
fn mix_on_a_channel_puts_its_sends_on_the_bus_faders() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    // Kick's column has the leftmost Mix over the name bar.
    let painted = ui.frames(1);
    let mix = painted
        .iter()
        .filter(|line| line.text == "Mix" && line.rect.top() < 800.0)
        .map(|line| line.rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("the columns show Mix");
    ui.click(mix);
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Channel(KICK)));
    assert!(shows(&painted, "Mix · Kick"));

    let show = fake.show();
    let before = fake.history().len();
    // Kick keeps its fader; Vox and Keys have none; then Main and the cue.
    let main = faders(&painted)[1];
    ui.drag(main, main + Vec2::new(0.0, 60.0), 6, false);
    ui.frames(2);
    let after = fake.show();
    assert!(after.channels[0].sends[0].level_db < 0.0, "the send moved");
    assert_eq!(
        after.buses[0].fader_db.to_bits(),
        show.buses[0].fader_db.to_bits()
    );
    let targets = targets_since(&fake, before);
    assert!(!targets.is_empty());
    assert!(
        targets
            .iter()
            .all(|target| *target == level(StripRef::Channel(KICK), MAIN)),
        "only the send level: {targets:?}"
    );
}

/// Esc ends the mix: the top bar no longer names it, and a channel fader
/// sets the channel fader again.
#[test]
fn escape_ends_the_mix() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.frames(2);
    escape(&mut ui);
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, None);
    assert!(!shows(&painted, "Mix · Aux"));

    let before = fake.history().len();
    let kick = faders(&painted)[0];
    ui.drag(kick, kick + Vec2::new(0.0, 60.0), 6, false);
    ui.frames(2);
    let targets = targets_since(&fake, before);
    assert!(!targets.is_empty());
    assert!(
        targets
            .iter()
            .all(|target| *target == ParamRef::Channel(KICK, ChannelParam::Fader)),
        "the channel fader: {targets:?}"
    );
}

/// The strip page of a bus lists the strips that send to it. A click on a
/// source's name selects it; Add source adds a send at the bus's tap.
#[test]
fn the_bus_page_lists_its_sources_and_adds_one() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Bus(MON));
    let painted = ui.open(Screen::Strip);
    assert!(shows(&painted, "Sources"));
    assert!(shows(&painted, "+ Add source"));

    let picker = ui.click_text("+ Add source");
    assert!(shows(&picker, "Add source"));
    ui.click(find(&picker, "02  Vox").center());
    ui.frames(2);
    let edits = last_edits(&fake);
    assert_eq!(
        edits,
        [Edit::AddSend {
            from: StripRef::Channel(VOX),
            send: BusSend::new(MON, BusPreset::Aux.default_tap()),
        }]
    );
    let painted = ui.frames(1);
    assert_eq!(
        painted.iter().filter(|line| line.text == "Pre").count(),
        2,
        "Kick and Vox feed Mon"
    );

    // The source rows are over the name bar: the first Kick is a source.
    ui.click_text("Kick");
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(KICK)));
}

/// Add bus as an FX return with Reverb: one transaction adds the bus named
/// after the effect, the effect fully wet in its first insert, and its send
/// to main; then the new bus is the active mix.
#[test]
fn an_fx_return_with_an_effect_is_one_transaction_and_starts_its_mix() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let before = fake.history().len();
    // "+ Add…" in the rail holds "+ Add bus".
    ui.click_text("+ Add…");
    ui.click_text("+ Add bus");
    ui.click_text("FX return");
    ui.click_text("Reverb");
    ui.click_in_row("Cancel  Esc", "Add");
    assert_eq!(fake.history().len(), before + 1, "one transaction");
    let edits = last_edits(&fake);
    let Some(Edit::AddBus { bus, .. }) = edits.first() else {
        panic!("the bus comes first: {edits:?}");
    };
    assert_eq!(bus.name, "Reverb");
    assert_eq!(bus.preset, BusPreset::FxReturn);
    assert!(bus.sends.iter().any(|send| send.bus == MAIN));
    let Some(Edit::CreateFx { fx, slot }) = edits.get(1) else {
        panic!("the effect comes next: {edits:?}");
    };
    assert_eq!(fx.kind, FxKind::Reverb);
    assert_eq!(
        *slot,
        lambda_model::InsertSlot {
            strip: StripRef::Bus(bus.id),
            index: 0,
        }
    );
    let mix = FxKind::Reverb
        .params()
        .iter()
        .find(|param| param.key == "mix_percent")
        .expect("Reverb has a mix");
    assert_eq!(
        fx.params.0.get(&mix.id).map(|value| value.to_bits()),
        Some(100.0_f32.to_bits())
    );

    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(bus.id)));
    assert!(shows(&painted, "Mix · Reverb"));
}

/// A "+ Send" that the engine refuses as stale leaves no draft behind: the
/// send that another client added meanwhile at -10 dB arrives and keeps
/// its level, and this client sends no level.
#[test]
fn a_refused_plus_send_sets_no_level() {
    use lambda_model::ParamValue;
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    let vox = faders(&painted)[1];
    let plus = (painted.iter())
        .filter(|line| line.text == "+ Send")
        .min_by(|a, b| {
            (a.rect.center().x - vox.x)
                .abs()
                .total_cmp(&(b.rect.center().x - vox.x).abs())
        })
        .map(|line| line.rect.center())
        .expect("Vox shows + Send");
    // Another client adds the send first; this client hears of it late.
    fake.hold(true);
    let mut send = BusSend::new(MON, Tap::PreFader);
    send.level_db = -10.0;
    fake.commit(Change::Edits(vec![Edit::AddSend {
        from: StripRef::Channel(VOX),
        send,
    }]));
    let before = fake.history().len();
    ui.click(plus);
    fake.hold(false);
    ui.frames(4);
    let set_vox = (fake.history().iter().skip(before)).any(|delta| match &delta.change {
        Change::Sets(sets) => sets.iter().any(|set| {
            set.target
                == ParamRef::Send {
                    from: StripRef::Channel(VOX),
                    to: MON,
                    param: SendParam::Level,
                }
                && set.value != ParamValue::Number(-10.0)
        }),
        _ => false,
    });
    assert!(!set_vox, "no level set for Vox");
    let level = (fake.show().channels[1].sends.iter())
        .find(|send| send.bus == MON)
        .map(|send| send.level_db);
    assert_eq!(level, Some(-10.0));
}

/// Kick's meters: `pre` at the pre-fader tap, silence after the fader.
fn kick_pre(pre: f32) -> lambda_protocol::MeterFrame {
    lambda_protocol::MeterFrame {
        strips: vec![lambda_protocol::StripMeters {
            strip: StripRef::Channel(KICK),
            input: vec![pre],
            pre_fader: vec![pre],
            post_fader: vec![f32::NEG_INFINITY],
            reduction: Vec::new(),
            automix: None,
            automix_open: false,
        }],
        ..lambda_protocol::MeterFrame::default()
    }
}

/// Runs one frame and counts the lit meter segments (2 px tall, in the
/// text colour) inside `area`.
fn lit_in(ui: &mut Harness, area: egui::Rect) -> usize {
    ui.time += 1.0 / 60.0;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, ui.size)),
        time: Some(ui.time),
        ..egui::RawInput::default()
    };
    let host = ui.host.clone();
    let output = ui.ctx.run_ui(input, |egui_ui| {
        ui.app.frame_with_host(egui_ui, &host);
    });
    let mut lit = 0;
    let mut stack: Vec<egui::Shape> = (output.shapes.into_iter())
        .map(|clipped| clipped.shape)
        .collect();
    while let Some(shape) = stack.pop() {
        match shape {
            egui::Shape::Vec(shapes) => stack.extend(shapes),
            egui::Shape::Rect(rect)
                if (rect.rect.height() - 2.0).abs() < 0.01
                    && rect.fill == lambda_ui::theme::Token::Text.color()
                    && area.contains_rect(rect.rect) =>
            {
                lit += 1;
            }
            _ => {}
        }
    }
    lit
}

/// A personal mix client with `groups` on Mon, settled.
fn personal(fake: &FakeLink, groups: Vec<lambda_ui::screens::personal::SendGroup>) -> Harness {
    let mut ui = Harness::new(fake);
    ui.ctx.enable_accesskit();
    ui.frames(4);
    fake.set_access(lambda_protocol::Access::Mix(vec![MON]));
    ui.app.view_mut().personal.groups = groups;
    ui.frames(4);
    ui
}

/// In a mix the send fader meters the strip's signal at the send's tap:
/// Kick's pre-fader send to Mon shows its pre-fader peaks, not the silent
/// post-fader ones.
#[test]
fn a_pre_fader_send_meters_before_the_fader() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    let [kick, vox, ..] = faders(&painted)[..] else {
        panic!("the mix shows Kick and Vox");
    };
    fake.send_meters(kick_pre(-6.0));
    ui.frames(1);
    // Kick's column below its controls: the fader and its meter.
    let column = egui::Rect::from_min_max(
        Pos2::new(kick.x - 16.0, kick.y - 400.0),
        Pos2::new(vox.x - 16.0, kick.y + 40.0),
    );
    let lit = lit_in(&mut ui, column);
    assert!(
        lit > 10,
        "the send meter shows the pre-fader peaks: {lit} lit"
    );
}

/// A personal mix group meters its loudest member at that member's send
/// tap: Kick's pre-fader send shows its pre-fader peaks.
#[test]
fn a_group_meters_its_members_at_their_taps() {
    use lambda_ui::screens::personal::SendGroup;
    let fake = FakeLink::new(demo_show());
    let groups = vec![SendGroup {
        name: "Drums".into(),
        members: vec![StripRef::Channel(KICK)],
    }];
    let mut ui = personal(&fake, groups);
    let fader = (ui.widgets.iter())
        .filter(|(_, label, _)| label == "Fader")
        .map(|(.., rect)| *rect)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the group has a fader");
    fake.send_meters(kick_pre(-6.0));
    ui.frames(1);
    let column = fader.expand2(egui::vec2(60.0, 0.0));
    let lit = lit_in(&mut ui, column);
    assert!(
        lit > 10,
        "the group meter shows the pre-fader peaks: {lit} lit"
    );
}

/// A pre-fader send into a bus that takes it before the inserts has no
/// meter at its tap: its meter says so, in its hover and accessible name,
/// on the Mixer in a mix and in the personal mix.
#[test]
fn a_send_meter_says_when_it_is_after_the_inserts() {
    let mut show = demo_show();
    for bus in show.buses.iter_mut().filter(|bus| bus.id == MON) {
        bus.pre_point = lambda_model::PreFaderPoint::BeforeInserts;
    }
    let note = "Meter: after the inserts";
    let fake = FakeLink::new(show.clone());
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.frames(2);
    let named = |ui: &Harness| ui.widgets.iter().any(|(_, label, _)| label == note);
    assert!(named(&ui), "the Mixer in a mix says it");
    let fake = FakeLink::new(show);
    let ui = personal(&fake, Vec::new());
    assert!(named(&ui), "the personal mix says it");
}

/// A group whose sending members are all between Off and the link floor
/// moves nothing: its fader is inert and reads Off.
#[test]
fn a_group_under_the_floor_is_inert() {
    use lambda_ui::screens::personal::SendGroup;
    let mut show = demo_show();
    show.channels[0].sends[1].level_db = -85.0;
    let fake = FakeLink::new(show);
    let groups = vec![SendGroup {
        name: "Drums".into(),
        members: vec![StripRef::Channel(KICK)],
    }];
    let mut ui = personal(&fake, groups);
    let painted = ui.frames(1);
    // The group page: the group's fader and the mix master's. Only the
    // master's takes the pointer.
    let live = (ui.widgets.iter())
        .filter(|(_, label, _)| label == "Fader")
        .count();
    assert_eq!(live, 1, "the group fader is inert");
    assert!(!shows(&painted, "-85.0"), "the group reads Off");
}
