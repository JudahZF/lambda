//! The selection of many strips: Ctrl-click and Shift-click on the name
//! bar, the count in the top bar, and the ganged fader, mute and send
//! changes, each as one request. Esc keeps only the primary before it ends
//! a mix. Headless, against the fake engine.

mod support;

use egui::{Event, Key, Modifiers, Pos2, Vec2};
use lambda_model::{Change, ChannelParam, Edit, LayerItem, ParamRef, StripRef};
use lambda_ui::FakeLink;
use support::harness::{Harness, Painted, shows};
use support::{KEYS, KICK, MON, VOX, demo_show};

/// The centre of the name bar tile that names `name`.
fn tile(painted: &[Painted], name: &str) -> Pos2 {
    painted
        .iter()
        .find(|line| line.text == name && line.rect.top() > 850.0)
        .unwrap_or_else(|| panic!("no tile {name:?}"))
        .rect
        .center()
}

/// A point on each labelled fader's travel, left to right: over its lowest
/// mark.
fn faders(painted: &[Painted]) -> Vec<Pos2> {
    let mut points: Vec<Pos2> = painted
        .iter()
        .filter(|line| line.text == "60")
        .map(|line| Pos2::new(line.rect.right() + 12.0, line.rect.center().y - 20.0))
        .collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x));
    points
}

/// The parameter set batches that the fake committed after its first
/// `from` deltas.
fn batches_since(fake: &FakeLink, from: usize) -> Vec<Vec<ParamRef>> {
    fake.history()[from..]
        .iter()
        .filter_map(|delta| match &delta.change {
            Change::Sets(sets) => Some(sets.iter().map(|set| set.target).collect()),
            _ => None,
        })
        .collect()
}

/// Selects the three channels: Kick as the primary, then Vox and Keys.
fn select_channels(ui: &mut Harness) {
    let view = ui.app.view_mut();
    view.select(StripRef::Channel(KICK));
    view.toggle_selected(LayerItem::Channel(VOX));
    view.toggle_selected(LayerItem::Channel(KEYS));
}

/// Ctrl-click adds a strip to the selection and removes it again;
/// Shift-click selects the range from the primary; the top bar counts the
/// strips; a plain click selects one strip again.
#[test]
fn ctrl_click_adds_and_removes_and_shift_click_selects_the_range() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    ui.click(tile(&painted, "Kick"));
    ui.modifiers = Modifiers::CTRL;
    ui.click(tile(&painted, "Keys"));
    let painted = ui.frames(2);
    assert_eq!(
        ui.app.view_mut().selection(),
        [LayerItem::Channel(KICK), LayerItem::Channel(KEYS)]
    );
    assert!(shows(&painted, "2 strips"), "the top bar counts them");
    // Half a second, so the next click is not a double-click.
    ui.frames(30);
    ui.click(tile(&painted, "Keys"));
    assert_eq!(ui.app.view_mut().selection(), [LayerItem::Channel(KICK)]);
    assert!(!shows(&ui.frames(2), "2 strips"));

    ui.modifiers = Modifiers::SHIFT;
    ui.frames(30);
    ui.click(tile(&painted, "Keys"));
    let painted = ui.frames(2);
    assert_eq!(
        ui.app.view_mut().selection(),
        [
            LayerItem::Channel(KICK),
            LayerItem::Channel(VOX),
            LayerItem::Channel(KEYS)
        ]
    );
    assert!(shows(&painted, "3 strips"));
    ui.modifiers = Modifiers::NONE;
    ui.frames(30);
    ui.click(tile(&painted, "Vox"));
    assert_eq!(ui.app.view_mut().selection(), [LayerItem::Channel(VOX)]);
}

/// A drag of one selected fader sends one request per move that moves
/// every selected fader by the same dB.
#[test]
fn a_ganged_fader_drag_moves_all_by_the_same_amount_in_one_request() {
    let mut show = demo_show();
    show.channels[1].fader_db = -10.0;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    select_channels(&mut ui);
    let before = fake.history().len();
    let kick = faders(&painted)[0];
    ui.drag(kick, kick - Vec2::new(0.0, 30.0), 6, false);
    ui.frames(2);
    let faders = [KICK, VOX, KEYS].map(|id| ParamRef::Channel(id, ChannelParam::Fader));
    let batches = batches_since(&fake, before);
    assert!(!batches.is_empty());
    assert!(
        batches.iter().all(|batch| batch[..] == faders),
        "one batch of the three faders per move: {batches:?}"
    );
    let show = fake.show();
    let [kick, vox, keys] = [0, 1, 2].map(|index| show.channels[index].fader_db);
    assert!(kick > 0.0, "the drag moved Kick up");
    assert!(
        (vox - (kick - 10.0)).abs() < 1e-3,
        "Vox moved as much: {vox}"
    );
    assert!((keys - kick).abs() < 1e-3, "Keys moved as much: {keys}");
}

/// M mutes every selected strip in one request.
#[test]
fn m_mutes_every_selected_strip_in_one_request() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    select_channels(&mut ui);
    let before = fake.history().len();
    ui.key(Key::M);
    assert_eq!(batches_since(&fake, before).len(), 1, "one request");
    assert!(fake.show().channels.iter().all(|channel| channel.mute));
}

/// In a bus's mix, the first move of one selected strip's send fader adds
/// the missing sends of every selected strip in one transaction, and they
/// end at the same level.
#[test]
fn a_ganged_send_move_adds_the_missing_sends_in_one_transaction() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().toggle_selected(LayerItem::Channel(KEYS));
    let vox = faders(&painted)[1];
    ui.drag(vox, vox - Vec2::new(0.0, 200.0), 12, false);
    ui.frames(3);
    let adds: Vec<Vec<StripRef>> = fake
        .history()
        .iter()
        .filter_map(|delta| match &delta.change {
            Change::Edits(edits) => Some(
                edits
                    .iter()
                    .filter_map(|edit| match edit {
                        Edit::AddSend { from, send } if send.bus == MON => Some(*from),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(
        adds,
        [vec![StripRef::Channel(VOX), StripRef::Channel(KEYS)]],
        "one transaction adds both sends"
    );
    let show = fake.show();
    let level = |index: usize| {
        show.channels[index]
            .sends
            .iter()
            .find(|send| send.bus == MON)
            .map(|send| send.level_db)
            .expect("the send exists")
    };
    assert!(level(1) > f32::NEG_INFINITY);
    assert!(
        (level(1) - level(2)).abs() < 1e-3,
        "{} {}",
        level(1),
        level(2)
    );
}

/// Esc first keeps only the primary of the selection; the next Esc ends
/// the mix.
#[test]
fn esc_clears_the_extra_selection_before_it_ends_the_mix() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    select_channels(&mut ui);
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    ui.frame(vec![escape.clone()]);
    assert_eq!(ui.app.view_mut().selection(), [LayerItem::Channel(KICK)]);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    ui.frame(vec![escape]);
    assert_eq!(ui.app.view_mut().mix, None);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(KICK)));
}
