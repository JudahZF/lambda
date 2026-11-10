//! The routing overview on the Patch screen: the grid of sends, a click and
//! a drag that add sends, the send editor, "Why is it silent?", and a large
//! show. Headless, against the fake engine.

mod support;

use egui::{Key, Pos2};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, Edit, InsertCount, Show,
    StripRef, Tap, Width,
};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, find, last_edits, shows};
use support::{KICK, MAIN, MON, VERB, VOX, demo_show};
use uuid::Uuid;

/// Opens the routing view of the Patch screen.
fn routing(fake: &FakeLink) -> (Harness, Vec<Painted>) {
    let mut ui = Harness::new(fake);
    ui.open(Screen::Patch);
    let painted = ui.click_text("Routing");
    (ui, painted)
}

/// The centre of the grid cell of the row named `row` and the bus column
/// named `column`: the row name at the left of the grid (over the name
/// bar), the column name at its top.
fn cell(painted: &[Painted], row: &str, column: &str) -> Pos2 {
    let y = painted
        .iter()
        .filter(|line| line.text == row && line.rect.top() < 650.0)
        .min_by(|a, b| a.rect.left().total_cmp(&b.rect.left()))
        .unwrap_or_else(|| panic!("no row {row:?}"))
        .rect
        .center()
        .y;
    let x = painted
        .iter()
        .filter(|line| line.text == column)
        .min_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .unwrap_or_else(|| panic!("no column {column:?}"))
        .rect
        .center()
        .x;
    Pos2::new(x, y)
}

/// The texts painted inside the cell at `at`.
fn in_cell(painted: &[Painted], at: Pos2) -> Vec<&str> {
    painted
        .iter()
        .filter(|line| {
            (line.rect.center().y - at.y).abs() < 6.0 && (line.rect.center().x - at.x).abs() < 40.0
        })
        .map(|line| line.text.as_str())
        .collect()
}

/// A cell shows its send's tap and level; an empty cell shows nothing.
#[test]
fn the_grid_shows_each_send_with_its_tap_and_level() {
    let mut show = demo_show();
    show.channels[0].sends[1].level_db = -6.0;
    let fake = FakeLink::new(show);
    let (_ui, painted) = routing(&fake);
    let kick_mon = in_cell(&painted, cell(&painted, "Kick", "Aux"));
    assert!(
        kick_mon.contains(&"Pre") && kick_mon.contains(&"-6.0"),
        "{kick_mon:?}"
    );
    let kick_main = in_cell(&painted, cell(&painted, "Kick", "Main"));
    assert!(
        kick_main.contains(&"Post") && kick_main.contains(&"0.0"),
        "{kick_main:?}"
    );
    assert!(in_cell(&painted, cell(&painted, "Vox", "Aux")).is_empty());
}

/// A click on an empty cell adds one send, at the bus's default tap and
/// 0 dB; a click on a cell that would make a loop does nothing.
#[test]
fn a_click_on_an_empty_cell_adds_the_send_and_a_loop_cell_does_nothing() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, painted) = routing(&fake);
    let before = fake.history().len();
    ui.click(cell(&painted, "Vox", "Aux"));
    ui.frames(2);
    assert_eq!(fake.history().len(), before + 1);
    assert_eq!(
        last_edits(&fake),
        [Edit::AddSend {
            from: StripRef::Channel(VOX),
            send: BusSend::new(MON, BusPreset::Aux.default_tap()),
        }]
    );
    // The FX return feeds Main, so Main cannot send to it.
    let painted = ui.frames(1);
    ui.click(cell(&painted, "Main", "FX return"));
    ui.frames(2);
    assert_eq!(fake.history().len(), before + 1, "a loop cell adds nothing");
}

/// A press on an empty cell and a drag down its column adds the sends of
/// the empty cells in the range, in one transaction.
#[test]
fn a_drag_down_a_column_adds_the_range_in_one_transaction() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, painted) = routing(&fake);
    let before = fake.history().len();
    // Kick and Keys do not send to the FX return; Vox does.
    let from = cell(&painted, "Kick", "FX return");
    let to = cell(&painted, "Keys", "FX return");
    ui.drag(from, to, 6, false);
    ui.frames(2);
    assert_eq!(fake.history().len(), before + 1, "one transaction");
    let added: Vec<StripRef> = last_edits(&fake)
        .into_iter()
        .map(|edit| match edit {
            Edit::AddSend { from, send } if send.bus == VERB => from,
            other => panic!("not a send to the return: {other:?}"),
        })
        .collect();
    assert_eq!(
        added,
        [StripRef::Channel(KICK), StripRef::Channel(support::KEYS)]
    );
}

/// A click on a send opens it in the editor: a typed level sets it, and
/// Remove, then Confirm remove, removes it.
#[test]
fn the_editor_sets_a_typed_level_and_removes_in_two_steps() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, painted) = routing(&fake);
    ui.click(cell(&painted, "Kick", "Main"));
    let painted = ui.frames(2);
    assert!(shows(&painted, "Kick to Main"), "the editor names the send");
    // Half a second, so the next two clicks are a double-click of their own.
    ui.frames(30);
    ui.double_click(find(&painted, "0.0 dB").center());
    ui.type_text("-6");
    ui.key(Key::Enter);
    let level = fake.show().channels[0].sends[0].level_db;
    assert_eq!(level.to_bits(), (-6.0_f32).to_bits());

    let painted = ui.click_text("Remove");
    assert!(shows(&painted, "Confirm remove"));
    assert!(
        fake.show().channels[0]
            .sends
            .iter()
            .any(|send| send.bus == MAIN)
    );
    ui.click_text("Confirm remove");
    assert!(
        !fake.show().channels[0]
            .sends
            .iter()
            .any(|send| send.bus == MAIN),
        "the second click removes it"
    );
}

/// "Why is it silent?" names the first stop of the selected strip: a
/// muted bus says so; a return whose path reaches no patched bus says
/// that no bus on its path has an output.
#[test]
fn the_silence_line_names_a_mute_and_an_unpatched_path() {
    let mut show = demo_show();
    show.buses[1].mute = true;
    let fake = FakeLink::new(show);
    let (mut ui, _) = routing(&fake);
    ui.app.view_mut().select(StripRef::Bus(MON));
    let painted = ui.frames(2);
    assert!(shows(&painted, "Aux: Muted"));
    ui.app.view_mut().select(StripRef::Bus(VERB));
    let painted = ui.frames(2);
    assert!(shows(
        &painted,
        "FX return: No bus on its path is patched to an output"
    ));
}

/// 64 channels that each send to 24 buses: the grid draws, and paints
/// only what is in view, far fewer texts than its 1 536 sends.
#[test]
fn a_large_show_draws_only_the_cells_in_view() {
    let mut show = Show::new(
        lambda_model::ShowId(Uuid::from_u128(7)),
        "Large",
        lambda_model::SampleRate::Hz48000,
        lambda_model::ClockSource::Tunnel,
    );
    show.buses = (0..24)
        .map(|_| {
            Bus::new(
                BusId::generate(),
                BusPreset::Aux,
                Width::Mono,
                BusProfile::In128,
            )
        })
        .collect();
    show.channels = (0..64)
        .map(|index| {
            let mut channel = Channel::new(
                ChannelId::generate(),
                format!("Ch {index}"),
                Width::Mono,
                InsertCount::Four,
            );
            channel.sends = (show.buses.iter())
                .map(|bus| BusSend::new(bus.id, Tap::PostFader))
                .collect();
            channel
        })
        .collect();
    let fake = FakeLink::new(show);
    let (mut ui, _) = routing(&fake);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Ch 0"), "the first row shows");
    assert!(
        painted.len() < 1536,
        "{} texts: only the cells in view are drawn",
        painted.len()
    );
}
