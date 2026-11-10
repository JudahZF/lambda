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
        let scene = Scene::capture(
            &show,
            id,
            number,
            name,
            Ramp::ZERO,
            RecallScope::everything(),
        );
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
    let painted = ui.frames(1);
    let pan = find(&painted, "Pan");
    let row = find(&painted, "Every strip");
    ui.click(egui::Pos2::new(pan.left() + 32.0, row.center().y));
    ui.frames(2);
    assert_eq!(fake.history().len(), before, "nothing is sent");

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
