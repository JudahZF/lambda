//! The verbs of the top bar (Copy, Paste, Reset), names, layer drags and
//! the edits that the strip page and its forms send. Headless, against the
//! fake engine.

mod support;

use egui::{Event, Pos2};
use lambda_model::{BusProfile, Change, Edit, FxKind, InsertSlot, LayerItem, StripRef};
use lambda_ui::app::Verb;
use lambda_ui::edits::NewChannels;
use lambda_ui::{FakeLink, Overlay, Screen};
use support::harness::{Harness, Painted, find, in_row, last_edits, shows};
use support::{COMP, KEYS, KICK, MON, VOCAL, VOX, demo_show};

fn press(ui: &mut Harness, key: egui::Key) {
    ui.frame(vec![Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
}

fn escape(ui: &mut Harness) {
    press(ui, egui::Key::Escape);
}

/// The centre of the first painted `text` in the strip page header.
fn in_header(painted: &[Painted], text: &str) -> Pos2 {
    painted
        .iter()
        .find(|line| line.text == text && line.rect.top() < 200.0)
        .map_or_else(
            || panic!("no {text:?} in the header"),
            |line| line.rect.center(),
        )
}

/// The number of transactions that the fake committed.
fn transactions(fake: &FakeLink) -> usize {
    fake.history()
        .iter()
        .filter(|delta| matches!(delta.change, Change::Edits(_) | Change::Combined { .. }))
        .count()
}

/// The centres of each painted `text` in the name bar, left to right.
fn in_names(painted: &[Painted], text: &str) -> Vec<Pos2> {
    let mut points: Vec<Pos2> = painted
        .iter()
        .filter(|line| line.text == text && line.rect.top() > 990.0)
        .map(|line| line.rect.center())
        .collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x));
    points
}

/// The label of the armed verb.
fn verb(ui: &mut Harness) -> Option<&'static str> {
    ui.app.view_mut().verb.map(Verb::label)
}

/// Copy takes one insert and disarms; Paste then puts it on two strips, in
/// one transaction each, and stays armed for more. The top bar and the
/// notice say what happened.
#[test]
fn copy_one_insert_then_paste_it_on_two_strips() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.open(Screen::Strip);
    ui.click_text("Copy");
    let painted = ui.frames(1);
    ui.click(find(&painted, "Comp").center());
    let painted = ui.frames(2);
    assert_eq!(verb(&mut ui), None, "Copy disarms after one target");
    assert_eq!(ui.app.view_mut().insert, None, "the block did not open");
    assert!(shows(&painted, "Copied Compressor from Kick insert 2"));
    assert!(shows(&painted, "Clipboard: Compressor from Kick insert 2"));

    ui.click_text("Paste");
    let before = transactions(&fake);
    // The first free position of Vox, then of Keys.
    for strip in [VOX, KEYS] {
        ui.app.view_mut().select(StripRef::Channel(strip));
        let painted = ui.frames(2);
        ui.click(find(&painted, "Insert 1").center());
        ui.frames(2);
    }
    let painted = ui.frames(2);
    assert_eq!(transactions(&fake), before + 2, "one transaction per paste");
    assert_eq!(verb(&mut ui), Some("Paste"), "Paste stays armed");
    assert!(ui.app.view_mut().overlay.is_none(), "no FX picker opened");
    assert!(shows(
        &painted,
        "Pasted Compressor from Kick insert 2 to Keys insert 1"
    ));
    let show = fake.show();
    for channel in &show.channels[1..] {
        let fx = channel.inserts[0].and_then(|id| show.fx(id).ok());
        assert_eq!(fx.map(|fx| fx.kind), Some(FxKind::Compressor));
    }
}

/// A strip's processing pastes onto the name tiles of two strips; the
/// tiles do not select, as their usual click would.
#[test]
fn a_strip_pastes_onto_name_tiles() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    // The names of the name bar, not the column heads over them.
    let tile = |ui: &mut Harness, name: &str| {
        let painted = ui.frames(1);
        ui.click(in_names(&painted, name)[0]);
        ui.frames(2);
    };
    ui.click_text("Copy");
    tile(&mut ui, "Kick");
    assert!(ui.app.view_mut().selected.is_none(), "Copy did not select");
    ui.click_text("Paste");
    let before = transactions(&fake);
    tile(&mut ui, "Vox");
    tile(&mut ui, "Keys");
    assert_eq!(transactions(&fake), before + 2);
    assert!(ui.app.view_mut().selected.is_none());
    let show = fake.show();
    let kick = show.channels[0].inserts[1].and_then(|id| show.fx(id).ok());
    for channel in &show.channels[1..] {
        let fx = channel.inserts[1].and_then(|id| show.fx(id).ok());
        assert_eq!(fx.map(|fx| fx.kind), kick.map(|fx| fx.kind));
    }
}

/// An armed Copy takes an insert tile of a mixer column as its target, by
/// the same path as a block of the strip page: it copies that insert and
/// opens nothing.
#[test]
fn an_armed_copy_takes_a_mixer_tile() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.click_text("Copy");
    let painted = ui.frames(1);
    ui.click(find(&painted, "Compressor").center());
    let painted = ui.frames(2);
    assert_eq!(verb(&mut ui), None, "Copy disarms after one target");
    assert_eq!(
        ui.app.view_mut().screen,
        Screen::Mixer,
        "the tile did not open"
    );
    assert!(shows(&painted, "Clipboard: Compressor from Kick insert 2"));
}

/// Esc first disarms the verb, and only the next Esc ends the mix. While
/// Copy is armed, Mix copies the sends and does not start a mix.
#[test]
fn esc_disarms_the_verb_before_it_ends_the_mix() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.frames(2);
    ui.click_text("Copy");
    escape(&mut ui);
    ui.frames(1);
    assert_eq!(verb(&mut ui), None);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    escape(&mut ui);
    ui.frames(1);
    assert_eq!(ui.app.view_mut().mix, None);

    ui.click_text("Copy");
    let painted = ui.frames(1);
    // Kick's Mix chip, in its name tile.
    ui.click(in_names(&painted, "Mix")[0]);
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, None, "no mix started");
    assert!(shows(&painted, "Copied 2 sends from Kick"));
    // A second click on the armed verb's button disarms it too.
    ui.click_text("Paste");
    ui.click_text("Paste");
    assert_eq!(verb(&mut ui), None);
}

/// A click on the strip page's name edits it in place: Enter renames the
/// strip, Esc cancels and renames nothing.
#[test]
fn the_name_edits_in_place() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    let painted = ui.open(Screen::Strip);
    ui.click(in_header(&painted, "Kick"));
    ui.frames(2);
    assert_eq!(ui.app.view_mut().title_edit.as_deref(), Some("Kick"));
    for _ in 0.."Kick".len() {
        press(&mut ui, egui::Key::Backspace);
    }
    ui.frame(vec![Event::Text("Snare".to_owned())]);
    press(&mut ui, egui::Key::Enter);
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::RenameStrip {
            strip: StripRef::Channel(KICK),
            name: "Snare".to_owned()
        }]
    );
    assert!(ui.app.view_mut().title_edit.is_none());

    let before = fake.history().len();
    let painted = ui.frames(1);
    ui.click(in_header(&painted, "Snare"));
    ui.frames(2);
    ui.frame(vec![Event::Text(" 2".to_owned())]);
    escape(&mut ui);
    ui.frames(2);
    assert!(ui.app.view_mut().title_edit.is_none());
    assert_eq!(fake.history().len(), before, "Esc renames nothing");
    assert_eq!(ui.app.view_mut().screen, Screen::Strip);
}

/// "Name strips…" in Strip settings names the run of channels in one
/// transaction, as its form shows them.
#[test]
fn name_strips_names_the_run_in_one_transaction() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.open(Screen::Strip);
    ui.click_text("Strip settings…");
    ui.click_text("Name strips…");
    let Some((Overlay::NameStrips(form), _)) = &mut ui.app.view_mut().overlay else {
        panic!("the form opens");
    };
    "Tom".clone_into(&mut form.prefix);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Names them Tom 1 to Tom 3."));
    ui.click_text("Name");
    let names: Vec<String> = fake
        .show()
        .channels
        .iter()
        .map(|ch| ch.name.clone())
        .collect();
    assert_eq!(names, ["Tom 1", "Tom 2", "Tom 3"]);
    assert_eq!(last_edits(&fake).len(), 3);
}

/// In layer edit mode, a name tile dragged onto another column swaps the
/// two columns in one `PutLayer`; the automatic layers become the show's
/// own in the same transaction.
#[test]
fn a_name_tile_drags_onto_another_column() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().layer_edit = true;
    let painted = ui.frames(2);
    let kick = in_names(&painted, "Kick")[0];
    let keys = in_names(&painted, "Keys")[0];
    ui.drag(kick, keys, 8, false);
    ui.frames(2);
    let edits = last_edits(&fake);
    assert!(edits.iter().all(|edit| matches!(edit, Edit::PutLayer(_))));
    let layers = fake.show().layers.layers;
    let channel = |id| Some(LayerItem::Channel(id));
    assert_eq!(
        layers[0].columns[..3],
        [channel(KEYS), channel(VOX), channel(KICK)]
    );
    assert!(
        ui.app.view_mut().overlay.is_none(),
        "a drag opens no picker"
    );
}

/// An insert block drags onto an empty position of its strip as one
/// `MoveFx`; the moved FX stays selected.
#[test]
fn an_insert_block_drag_sends_move_fx() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    let painted = ui.open(Screen::Strip);
    let from = find(&painted, "Comp").center();
    // The first free position: Kick's insert 1.
    let to = find(&painted, "Insert 1").center();
    ui.drag(from, to, 8, false);
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::MoveFx {
            fx: COMP,
            slot: InsertSlot {
                strip: StripRef::Channel(KICK),
                index: 0
            }
        }]
    );
    assert_eq!(ui.app.view_mut().insert, Some(0));
}

/// The bus page's input profile picker sends `SetBusProfile`.
#[test]
fn the_bus_profile_picker_sends_set_bus_profile() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Bus(MON));
    ui.open(Screen::Strip);
    ui.click_in_row("Input connections", "64");
    assert_eq!(
        last_edits(&fake),
        [Edit::SetBusProfile {
            bus: MON,
            profile: BusProfile::In64
        }]
    );
}

/// "Save inserts as template…" sends `PutTemplate` with each insert's kind
/// and bypass by position; the Add channels form removes a template in two
/// steps.
#[test]
fn templates_save_with_bypass_and_remove_in_two_steps() {
    let mut show = demo_show();
    show.fx[0].bypass = true;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.open(Screen::Strip);
    ui.click_text("Strip settings…");
    ui.click_text("Save inserts as template…");
    ui.click_text("Save");
    let [Edit::PutTemplate(template)] = &last_edits(&fake)[..] else {
        panic!("one PutTemplate");
    };
    assert_eq!(template.name, "Kick");
    let kinds: Vec<Option<(FxKind, bool)>> = template
        .inserts
        .iter()
        .map(|fx| fx.as_ref().map(|fx| (fx.kind, fx.bypass)))
        .collect();
    assert_eq!(kinds, [None, Some((FxKind::Compressor, true))]);

    ui.open(Screen::Mixer);
    ui.app.view_mut().overlay = Some((
        Overlay::AddChannels(NewChannels::default()),
        Pos2::new(400.0, 200.0),
    ));
    // The popover sizes itself in its first frame.
    let painted = ui.frames(3);
    ui.click(in_row(&painted, "Vocal", "Remove"));
    let painted = ui.frames(2);
    assert!(
        fake.show().templates.iter().any(|t| t.id == VOCAL),
        "one click asks"
    );
    ui.click(in_row(&painted, "Vocal", "Confirm"));
    ui.frames(2);
    assert_eq!(last_edits(&fake), [Edit::RemoveTemplate(VOCAL)]);
    assert!(ui.app.view_mut().overlay.is_some(), "the form stays open");
}
