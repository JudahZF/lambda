//! The Scenes screen's show control: Go names the next scene, the list
//! marks the last and the next scene in words, Undo recall follows the
//! engine's flag, a locked scene has no Update or Remove, and the notes
//! field commits. Headless, against the fake engine.

mod support;

use egui::Event;
use lambda_model::{Edit, Ramp, RecallScope, Scene, SceneId, ScenePointers, Show};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, find, in_row, last_edits, shows};
use support::{KICK, demo_show};
use uuid::Uuid;

const INTRO: SceneId = SceneId(Uuid::from_u128(0x51));
const VERSE: SceneId = SceneId(Uuid::from_u128(0x52));
const CHORUS: SceneId = SceneId(Uuid::from_u128(0x53));

/// The demo show with scenes 1 Intro, 2 Verse and 5 Chorus, which store
/// Kick's fader at -10, -20 and -30 dB, and Verse as the next scene.
fn show() -> Show {
    let mut show = demo_show();
    for (id, number, name, db) in [
        (INTRO, 1, "Intro", -10.0),
        (VERSE, 2, "Verse", -20.0),
        (CHORUS, 5, "Chorus", -30.0),
    ] {
        show.channels[0].fader_db = db;
        let scene = show
            .capture_scene(id, number, name, Ramp::ZERO, RecallScope::everything())
            .unwrap();
        show.scenes.push(scene);
    }
    show.channels[0].fader_db = 0.0;
    show.pointers.next = Some(VERSE);
    show.validate().unwrap();
    show
}

fn scenes(fake: &FakeLink) -> Harness {
    let mut ui = Harness::new(fake);
    ui.open(Screen::Scenes);
    ui
}

fn kick_db(fake: &FakeLink) -> f32 {
    fake.show().channel(KICK).unwrap().fader_db
}

/// Go names the next scene; a click recalls it, and Go then names the
/// scene after it. The list marks the last and the next scene in words.
#[test]
#[allow(clippy::float_cmp, reason = "a recall sets the exact stored value")]
fn go_names_the_next_scene_and_the_list_marks_last_and_next() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    let painted = ui.frames(1);
    assert!(shows(&painted, "Go: 2 Verse"));
    in_row(&painted, "  2  Verse", "Next");

    let painted = ui.click_text("Go: 2 Verse");
    assert_eq!(kick_db(&fake), -20.0);
    assert_eq!(
        last_edits(&fake),
        [Edit::SetScenePointers(ScenePointers {
            last: Some(VERSE),
            next: Some(CHORUS),
            undo: true,
            ..ScenePointers::default()
        })]
    );
    assert!(shows(&painted, "Go: 5 Chorus"));
    in_row(&painted, "  2  Verse", "Last");
    in_row(&painted, "  5  Chorus", "Next");

    // Previous and Next move the next scene without a recall.
    ui.click_text("Previous");
    assert!(shows(&ui.frames(1), "Go: 2 Verse"));
    ui.click_text("Next");
    ui.click_text("Next");
    let painted = ui.frames(1);
    assert!(shows(&painted, "Go"), "past the last scene, Go names none");
    assert_eq!(fake.show().pointers.next, None);
    assert_eq!(kick_db(&fake), -20.0);

    // Set as next on the selected scene.
    ui.click_text("  1  Intro");
    ui.click_text("Set as next");
    assert!(shows(&ui.frames(1), "Go: 1 Intro"));
}

/// Undo recall does nothing while the engine cannot undo, and takes the
/// recall back once it can.
#[test]
#[allow(clippy::float_cmp, reason = "an undo sets the exact value")]
fn undo_recall_follows_the_engine_flag() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    let before = fake.history().len();
    ui.click_text("Undo recall");
    assert_eq!(fake.history().len(), before, "no recall to undo");

    ui.click_text("Go: 2 Verse");
    assert!(fake.show().pointers.undo);
    ui.click_text("Undo recall");
    assert_eq!(kick_db(&fake), 0.0);
    assert_eq!(fake.show().pointers, show().pointers);
    let after = fake.history().len();
    ui.click_text("Undo recall");
    assert_eq!(fake.history().len(), after, "one level");
}

/// A locked scene says so on its row. Update and Remove do nothing, and
/// its scope does not change; the Locked switch unlocks it.
#[test]
fn a_locked_scene_has_no_update_remove_or_scope_change() {
    let mut locked = show();
    locked.scenes[1].locked = true;
    let fake = FakeLink::new(locked);
    let mut ui = scenes(&fake);
    ui.click_text("  2  Verse");
    let painted = ui.frames(1);
    assert!(shows(&painted, "Locked · Cut"));
    let before = fake.history().len();
    for label in ["Update", "Remove"] {
        let painted = ui.click_text(label);
        assert!(!shows(
            &painted,
            &format!("Confirm {}", label.to_lowercase())
        ));
    }
    let painted = ui.click_text("Scope");
    let pan = find(&painted, "Pan");
    let row = find(&painted, "Every strip");
    ui.click(egui::Pos2::new(pan.left() + 32.0, row.center().y));
    ui.frames(2);
    assert_eq!(fake.history().len(), before, "nothing is sent");

    ui.click_text("Scene");
    ui.click_text("Locked");
    assert!(!fake.show().scene(VERSE).unwrap().locked);
    assert!(shows(&ui.frames(1), "Cut"));
}

/// The notes field commits on Enter, as one `PutScene` that changes only
/// the notes.
#[test]
fn the_notes_field_commits_on_enter() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    ui.click_text("  2  Verse");
    ui.click_text("Notes for the operator");
    ui.frame(vec![Event::Text("Band in".to_owned())]);
    ui.frame(vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    ui.frames(2);
    let expected = Scene {
        notes: "Band in".to_owned(),
        ..show().scenes[1].clone()
    };
    assert_eq!(last_edits(&fake), [Edit::PutScene(expected)]);
    assert!(shows(&ui.frames(1), "Band in"));
}

/// The recall safes list an FX rule by strip, insert number and name, and
/// say what it does; Remove rule removes only that rule. A grid click
/// keeps the FX rules.
#[test]
fn an_fx_rule_is_shown_by_name_and_can_be_removed() {
    use lambda_model::{GroupSet, ParamGroup, ScopeRule, StripSet};
    use support::COMP;

    let mut safe = show();
    let strip_rule = ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY.with(ParamGroup::Pan),
    };
    safe.safes = RecallScope(vec![
        strip_rule.clone(),
        ScopeRule {
            strips: StripSet::Fx(COMP),
            groups: GroupSet::INSERTS,
        },
    ]);
    safe.validate().unwrap();
    let fake = FakeLink::new(safe);
    let mut ui = scenes(&fake);
    ui.click_text("Scope");
    let painted = ui.click_text("Recall safes");
    in_row(&painted, "Kick · Insert 2 · Compressor", "Safe");

    let fader = find(&painted, "Fader");
    let row = find(&painted, "Every strip");
    ui.click(egui::Pos2::new(fader.left() + 32.0, row.center().y));
    ui.frames(2);
    let safes = fake.show().safes;
    assert!(safes.0[0].groups.contains(ParamGroup::FaderMute));
    assert!(
        safes.fx_rule(COMP).is_some(),
        "a grid click keeps the FX rule"
    );

    let painted = ui.click_text("Remove rule");
    assert!(!shows(&painted, "Kick · Insert 2 · Compressor"));
    assert_eq!(fake.show().safes.fx_rule(COMP), None);
    assert_eq!(fake.show().safes.0[0].strips, StripSet::All);
}

/// Council finding: Go sends the scene that it names, and waits for the
/// engine's answer, so a second press on a slow link cannot recall the
/// scene after it.
#[test]
#[allow(clippy::float_cmp, reason = "a recall sets the exact stored value")]
fn go_waits_for_the_answer_to_the_first_press() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    ui.frames(1);
    fake.hold(true);
    let painted = ui.click_text("Go: 2 Verse");
    assert!(shows(&painted, "Go: 2 Verse · waiting"));
    ui.click_text("Go: 2 Verse · waiting");
    fake.hold(false);
    let painted = ui.frames(2);
    assert_eq!(kick_db(&fake), -20.0, "one recall, of Verse");
    assert_eq!(fake.show().pointers.last, Some(VERSE));
    assert!(shows(&painted, "Go: 5 Chorus"));
}

/// Scenes by reference: the mirror holds the scene heads only. The detail
/// shows the stored values from the head's counts, and Duplicate names
/// the same body, so no client needs a body for a list or a copy.
#[test]
fn the_list_reads_heads_only_and_a_duplicate_names_the_same_body() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    ui.click_text("  2  Verse");
    let mirrored = ui.app.session().mirror().show().unwrap().clone();
    assert!(mirrored.scene_data.is_empty(), "heads only");
    let verse = mirrored.scene(VERSE).unwrap();
    let painted = ui.frames(1);
    assert!(shows(
        &painted,
        &format!("{} stored values", verse.counts.values)
    ));

    ui.click_text("Duplicate");
    ui.frames(2);
    let edits = last_edits(&fake);
    let [Edit::PutScene(copy)] = edits.as_slice() else {
        panic!("one new head: {edits:?}");
    };
    assert_eq!((copy.body, copy.counts), (verse.body, verse.counts));
    let engine = fake.show();
    assert_eq!(engine.scene_content(copy), engine.scene_content(verse));
}

/// Finding U5: Update across scenes says what it did only once the engine
/// answers. While the answer waits, the button says `Updating…` and the
/// banner says nothing of a result.
#[test]
fn a_scene_tool_reports_the_engine_answer_not_the_click() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    ui.click_text("Tools");
    ui.click_text("Update 3 scenes");
    fake.hold(true);
    let painted = ui.click_text("Confirm: update 3 scenes");
    assert!(shows(&painted, "Updating…"));
    assert!(!support::harness::contains(&painted, "Updated 3 scenes."));
    fake.hold(false);
    let painted = ui.frames(3);
    assert!(support::harness::contains(&painted, "Updated 3 scenes."));
    assert!(shows(&painted, "Update 3 scenes"));
}

/// The Scene tab heads its actions and its MIDI and OSC messages as one
/// part: "Actions and messages".
#[test]
fn the_scene_tab_heads_actions_and_messages() {
    let mut show = demo_show();
    if let Ok(scene) = show.capture_scene(
        lambda_model::SceneId::generate(),
        1,
        "Walk-in",
        lambda_model::Ramp::ZERO,
        lambda_model::RecallScope::everything(),
    ) {
        show.scenes.push(scene);
    }
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Scenes);
    assert!(shows(&painted, "Actions and messages"));
}

/// The action picker offers only what a scene can run: the states of an
/// object (a switch, a source, a solo), never a number such as an FX
/// choice of Kick's compressor.
#[test]
fn the_action_picker_offers_states_only() {
    use lambda_ui::screens::softkeys::Owner;
    let mut show = demo_show();
    if let Ok(scene) = show.capture_scene(
        SceneId::generate(),
        1,
        "Walk-in",
        Ramp::ZERO,
        RecallScope::everything(),
    ) {
        show.scenes.push(scene);
    }
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.size = egui::Vec2::new(1600.0, 3000.0);
    ui.frames(4);
    ui.app.view_mut().scenes.action_picker =
        Some(Some(Owner::Strip(lambda_model::StripRef::Channel(KICK))));
    let mut painted = ui.open(Screen::Scenes);
    let states = find(&painted, "States of Kick");
    let list = egui::Pos2::new(states.left() + 40.0, states.bottom() + 40.0);
    // Every row of the list, as it scrolls.
    let mut rows: Vec<String> = Vec::new();
    for _ in 0..30 {
        rows.extend((painted.iter()).map(|line| line.text.clone()));
        painted = ui.scroll(list, egui::Vec2::new(0.0, -40.0));
    }
    assert!(rows.iter().any(|row| row == "Mute Kick"), "{rows:?}");
    // The compressor's detector is a number: no row sets it.
    for choice in ["Peak", "RMS", "Slow opto", "Punch"] {
        assert!(
            !rows.iter().any(|row| row.contains(choice)),
            "a number state is offered: {choice}"
        );
    }
}

/// Finding U11 (round 7): when every other scene of the range has the
/// selected scene's scope, Copy scope says so, not only "to 0 scenes".
#[test]
fn copy_scope_says_why_it_copies_to_none() {
    let fake = FakeLink::new(show());
    let mut ui = scenes(&fake);
    let painted = ui.click_text("Tools");
    assert!(
        support::harness::contains(&painted, "has the scope of")
            && support::harness::contains(&painted, "already"),
        "Copy scope says why it copies to no scene"
    );
}
