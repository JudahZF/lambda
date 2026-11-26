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
        .filter(|line| line.text == "-60")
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

/// In a bus's mix, "+ Send" on one selected strip adds the missing sends
/// of every selected strip in one transaction, and they end at the same
/// level, Off.
#[test]
fn plus_send_adds_the_missing_sends_of_the_selection_in_one_transaction() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let painted = ui.frames(2);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().toggle_selected(LayerItem::Channel(KEYS));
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
    ui.click(plus);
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
    assert!(
        level(1) == f32::NEG_INFINITY && level(2) == f32::NEG_INFINITY,
        "both start at Off"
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

/// "+ Send" on a strip of a selection adds the missing sends only: a
/// selected strip whose send to the mix exists keeps its level, and no
/// parameter set goes with the add.
#[test]
fn plus_send_never_changes_a_send_that_exists() {
    let mut show = demo_show();
    show.channels[0].sends[1].level_db = -10.0;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().toggle_selected(LayerItem::Channel(KICK));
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
    let before = fake.history().len();
    ui.click(plus);
    ui.frames(3);
    let changes: Vec<Change> = (fake.history().into_iter().skip(before))
        .map(|delta| delta.change)
        .collect();
    assert!(
        matches!(&changes[..], [Change::Edits(edits)] if matches!(
            &edits[..],
            [Edit::AddSend { from: StripRef::Channel(from), .. }] if *from == VOX
        )),
        "one AddSend for Vox and nothing else: {changes:?}"
    );
    let kick = fake.show().channels[0].sends[1].level_db;
    assert!((kick + 10.0).abs() < 1e-3, "Kick stays at -10 dB: {kick}");
}

/// The `AddSend` pairs of every transaction after the first `from` deltas.
fn adds_since(fake: &FakeLink, from: usize) -> Vec<Vec<(StripRef, lambda_model::BusId)>> {
    (fake.history().into_iter().skip(from))
        .filter_map(|delta| match delta.change {
            Change::Edits(edits) => Some(
                (edits.iter())
                    .filter_map(|edit| match edit {
                        Edit::AddSend { from, send } => Some((*from, send.bus)),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

/// In a channel's mix the columns are buses: "+ Send" adds that channel's
/// sends to the selected buses, never a send of another selected channel.
#[test]
fn plus_send_in_a_channels_mix_acts_on_the_buses_that_show() {
    use support::VERB;
    for (selection, want) in [
        // Two channels selected: Kick's mix adds Kick to Verb only.
        (
            vec![LayerItem::Channel(KICK), LayerItem::Channel(VOX)],
            vec![(StripRef::Channel(KICK), VERB)],
        ),
        // Two buses selected: Kick's sends to both.
        (
            vec![LayerItem::Bus(VERB), LayerItem::Bus(MON)],
            vec![
                (StripRef::Channel(KICK), MON),
                (StripRef::Channel(KICK), VERB),
            ],
        ),
    ] {
        let mut show = demo_show();
        show.channels[0].sends.retain(|send| send.bus != MON);
        let fake = FakeLink::new(show);
        let mut ui = Harness::new(&fake);
        ui.frames(4);
        let view = ui.app.view_mut();
        view.select(selection[0].strip().expect("a strip"));
        view.toggle_selected(selection[1]);
        view.toggle_mix(StripRef::Channel(KICK));
        // Layer B holds the buses.
        view.layer = 1;
        let painted = ui.frames(2);
        let plus = (painted.iter())
            .filter(|line| line.text == "+ Send")
            .map(|line| line.rect.center())
            .next_back()
            .expect("a bus column shows + Send");
        let before = fake.history().len();
        ui.click(plus);
        ui.frames(3);
        let mut adds = adds_since(&fake, before);
        for pairs in &mut adds {
            pairs.sort_by_key(|(_, bus)| *bus != MON);
        }
        assert_eq!(adds, [want]);
    }
}
