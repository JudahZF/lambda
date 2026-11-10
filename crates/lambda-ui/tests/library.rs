//! The preset library: an effect's Library lists the presets of its kind,
//! applies one at a click and reverts it, saves, overwrites and deletes
//! user presets, keeps factory presets read-only and reads every page; the
//! strip library stores and recalls a strip with its recall switches and
//! disables a preset that does not fit. Headless, against the fake
//! engine, which keeps presets as the engine does.

mod support;

use egui::{Event, Pos2, Vec2};
use lambda_model::{
    Change, Edit, FxKind, InsertSlot, ParamRef, ParamSet, ParamValue, Preset, PresetBody, PresetFx,
    PresetId, StripPreset, StripRef, factory_presets,
};
use lambda_ui::{FakeLink, Overlay, Screen};
use support::harness::{Harness, Painted, contains, last_edits, shows};
use support::{COMP, KICK, VOX, demo_show};

/// The centres of each painted `text` in the open library popover, top
/// to bottom: under its title and no wider than it.
fn in_popover_all(painted: &[Painted], text: &str) -> Vec<Pos2> {
    let title = painted
        .iter()
        .find(|line| {
            ["FX library", "Strip library", "Add from library"].contains(&line.text.as_str())
        })
        .map(|line| line.rect)
        .expect("a library popover");
    let mut found: Vec<Pos2> = painted
        .iter()
        .filter(|line| {
            line.text == text
                && line.rect.top() >= title.top()
                && (title.left() - 1.0..title.left() + 320.0).contains(&line.rect.left())
        })
        .map(|line| line.rect.center())
        .collect();
    found.sort_by(|a, b| a.y.total_cmp(&b.y));
    found
}

/// The centre of the first painted `text` in a popover.
fn in_popover(painted: &[Painted], text: &str) -> Pos2 {
    *in_popover_all(painted, text)
        .first()
        .unwrap_or_else(|| panic!("no {text:?} in the popover"))
}

/// Puts the cursor at the end of the name field that shows `text` (the
/// lowest `text` of the popover), and types `more`.
fn type_after(ui: &mut Harness, text: &str, more: &str) {
    let painted = ui.frames(1);
    let field = *in_popover_all(&painted, text)
        .last()
        .unwrap_or_else(|| panic!("no field with {text:?}"));
    ui.click(field);
    press(ui, egui::Key::End);
    ui.frame(vec![Event::Text(more.to_owned())]);
}

/// Clicks `text` in the popover, then runs frames for the answers.
fn click(ui: &mut Harness, text: &str) -> Vec<Painted> {
    let painted = ui.frames(1);
    ui.click(in_popover(&painted, text));
    ui.frames(4)
}

fn press(ui: &mut Harness, key: egui::Key) {
    ui.frame(vec![Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
}

/// The strip page of Kick with its compressor (insert 2) open.
fn kick_compressor(fake: &FakeLink) -> Harness {
    let mut ui = Harness::new(fake);
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(StripRef::Channel(KICK));
    view.insert = Some(1);
    ui.open(Screen::Strip);
    ui
}

/// The factory compressor presets, in program order.
fn factory_compressors() -> Vec<(String, PresetFx)> {
    factory_presets()
        .filter_map(|preset| match preset.body {
            PresetBody::Fx(fx) if fx.kind == FxKind::Compressor => Some((preset.name, fx)),
            _ => None,
        })
        .collect()
}

/// The compressor's settings in the engine's show.
fn compressor(fake: &FakeLink) -> PresetFx {
    PresetFx::of(fake.show().fx(COMP).expect("the compressor"))
}

/// Every value that `fx` sets, a left-out value at its default, and the
/// bypass.
fn values(fx: &PresetFx) -> (Vec<u32>, bool) {
    let values = fx.kind.params().iter();
    let values = values.map(|desc| fx.params.value(desc).to_bits());
    (values.collect(), fx.bypass)
}

/// A user preset of the compressor's settings, named `name`.
fn user_compressor(fake: &FakeLink, name: &str) -> Preset {
    Preset {
        id: PresetId::generate(),
        name: name.to_owned(),
        factory: false,
        body: PresetBody::Fx(compressor(fake)),
    }
}

/// The Library button lists the factory compressor presets by name, each
/// marked Factory. A click applies one at once as parameter sets on the
/// same instance (an audition), and the popover stays; Revert puts back
/// the settings from when it opened.
#[test]
fn a_compressor_library_auditions_and_reverts() {
    let fake = FakeLink::new(demo_show());
    let mut ui = kick_compressor(&fake);
    let original = compressor(&fake);
    let painted = ui.click_text("Library");
    let factory = factory_compressors();
    assert!(factory.len() > 1);
    for (name, _) in &factory {
        assert!(shows(&painted, name), "{name} is listed");
    }
    assert!(shows(&painted, "Factory"));
    assert!(!shows(&painted, "Tom"), "no gate preset");

    let (name, glue) = &factory[3];
    let before = fake.history().len();
    let painted = click(&mut ui, name);
    let history = fake.history();
    assert!(
        history[before..]
            .iter()
            .all(|delta| matches!(delta.change, Change::Sets(_))),
        "an audition sets values: no structural edit"
    );
    assert_eq!(
        values(&compressor(&fake)),
        values(glue),
        "the instance has {name}'s values"
    );
    assert!(history.len() > before, "the sets went");
    assert!(fake.show().fx(COMP).is_ok(), "the same instance");
    assert!(shows(&painted, "Revert"), "the popover stays open");

    click(&mut ui, "Revert");
    assert_eq!(values(&compressor(&fake)), values(&original));
}

/// Save as new stores the instance's settings as a user preset, which the
/// list then shows. Overwrite and Delete each ask first; Rename renames.
/// A factory preset offers none of the three.
#[test]
fn user_presets_save_overwrite_rename_and_delete() {
    let fake = FakeLink::new(demo_show());
    let mut ui = kick_compressor(&fake);
    ui.click_text("Library");
    let painted = click(&mut ui, "Glue");
    for word in ["Rename", "Overwrite", "Delete"] {
        assert!(!shows(&painted, word), "a factory preset has no {word}");
    }
    assert!(contains(&painted, "read-only"));

    click(&mut ui, "Save as new…");
    click(&mut ui, "Preset name");
    ui.frame(vec![Event::Text("Kick punch".to_owned())]);
    let painted = click(&mut ui, "Save");
    let stored = fake.presets();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "Kick punch");
    assert_eq!(stored[0].body, PresetBody::Fx(compressor(&fake)));
    assert!(shows(&painted, "Kick punch"), "the list shows it");

    // Another client changes the threshold; Overwrite stores the change.
    let threshold = FxKind::Compressor.params()[0];
    fake.commit(Change::Sets(vec![ParamSet {
        target: ParamRef::Fx(COMP, threshold.id),
        value: ParamValue::Number(threshold.min),
        ramp: None,
    }]));
    let painted = click(&mut ui, "Overwrite");
    assert!(shows(&painted, "Confirm overwrite"));
    assert_ne!(fake.presets()[0].body, PresetBody::Fx(compressor(&fake)));
    click(&mut ui, "Confirm overwrite");
    assert_eq!(fake.presets()[0].body, PresetBody::Fx(compressor(&fake)));
    assert_eq!(fake.presets()[0].name, "Kick punch");

    click(&mut ui, "Rename");
    type_after(&mut ui, "Kick punch", " 2");
    click(&mut ui, "Done");
    assert_eq!(fake.presets()[0].name, "Kick punch 2");

    let painted = click(&mut ui, "Delete");
    assert!(shows(&painted, "Confirm delete"));
    assert_eq!(fake.presets().len(), 1, "nothing until Confirm");
    let painted = click(&mut ui, "Confirm delete");
    assert!(fake.presets().is_empty());
    assert!(!shows(&painted, "Kick punch 2"));
}

/// A list longer than one page comes in pages: the library asks for the
/// next page until it has them all, and shows the last preset.
#[test]
fn a_long_list_is_read_page_by_page() {
    let fake = FakeLink::new(demo_show());
    let count = lambda_protocol::MAX_PRESET_PAGE + 8;
    let presets: Vec<Preset> = (0..count)
        .map(|n| user_compressor(&fake, &format!("User {n:04}")))
        .collect();
    fake.store_presets(presets);
    let mut ui = kick_compressor(&fake);
    ui.click_text("Library");
    let painted = ui.frames(6);
    assert!(!contains(&painted, "Loading"));
    let first = in_popover(&painted, "Vocal");
    // Scroll the list to its end.
    for _ in 0..40 {
        ui.frame(vec![
            Event::PointerMoved(first),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -4000.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    let painted = ui.frames(2);
    let last = format!("User {:04}", count - 1);
    assert!(shows(&painted, &last), "the second page shows");
}

/// The strip library stores Kick's processing with the chosen parts, and
/// recalls it onto Vox after a second click, with only the parts that the
/// recall switches name.
#[test]
fn a_strip_preset_stores_and_recalls_with_its_switches() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.open(Screen::Strip);
    ui.click_text("Library…");
    click(&mut ui, "Save strip as preset…");
    click(&mut ui, "Name and colour");
    type_after(&mut ui, "Kick", " lead");
    click(&mut ui, "Save");
    let stored = fake.presets();
    assert_eq!(stored.len(), 1);
    let PresetBody::Strip(preset) = &stored[0].body else {
        panic!("a strip preset")
    };
    assert_eq!(stored[0].name, "Kick lead");
    assert_eq!(preset.inserts.len(), 4);
    assert!(preset.inserts[1].is_some(), "the compressor");
    assert!(preset.input.is_some() && preset.label.is_some());

    ui.app.view_mut().overlay = None;
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.frames(2);
    ui.click_text("Library…");
    click(&mut ui, "Kick lead");
    let before = fake.history().len();
    let painted = click(&mut ui, "Recall");
    assert!(shows(&painted, "Confirm recall"));
    assert_eq!(fake.history().len(), before, "nothing until Confirm");
    click(&mut ui, "Confirm recall");
    let show = fake.show();
    let vox = show.channel(VOX).expect("Vox");
    let fx = vox.inserts[1].and_then(|id| show.fx(id).ok());
    assert_eq!(fx.map(|fx| fx.kind), Some(FxKind::Compressor));
    assert_eq!(vox.name, "Vox", "the name is off by default");

    // Only the name and colour, now.
    click(&mut ui, "Inserts");
    click(&mut ui, "Name and colour");
    click(&mut ui, "Recall");
    click(&mut ui, "Confirm recall");
    let show = fake.show();
    let vox = show.channel(VOX).expect("Vox");
    assert_eq!(vox.name, "Kick");
    assert!(vox.inserts[1].is_some(), "the inserts stay");
}

/// A strip preset that fills a position the strip lacks shows disabled,
/// with the reason, and offers no recall.
#[test]
fn a_strip_preset_that_does_not_fit_is_disabled() {
    let fake = FakeLink::new(demo_show());
    let mut inserts = vec![None; 8];
    inserts[5] = Some(compressor(&fake));
    fake.store_presets([Preset {
        id: PresetId::generate(),
        name: "Eight inserts".to_owned(),
        factory: false,
        body: PresetBody::Strip(StripPreset {
            inserts,
            input: None,
            label: None,
        }),
    }]);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.open(Screen::Strip);
    let painted = ui.click_text("Library…");
    let painted = if shows(&painted, "Needs insert 6") {
        painted
    } else {
        ui.frames(4)
    };
    assert!(shows(&painted, "Needs insert 6"));
    let painted = click(&mut ui, "Eight inserts");
    assert!(!shows(&painted, "Recall"), "it cannot be picked");
}

/// "From library…" in the FX picker lists the FX presets with their kind;
/// a pick adds the FX with the preset's settings and closes the popover.
#[test]
fn an_empty_position_adds_an_fx_from_the_library() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let slot = InsertSlot {
        strip: StripRef::Channel(KICK),
        index: 0,
    };
    ui.app.view_mut().overlay = Some((Overlay::FxPicker(slot), Pos2::new(200.0, 200.0)));
    // A new popover sizes itself in its first frame.
    ui.frames(1);
    ui.click_text("From library…");
    let painted = ui.frames(4);
    assert!(shows(&painted, "Compressor · Factory"));
    assert!(shows(
        &painted,
        &format!("{} · Factory", FxKind::Gate.name())
    ));
    let glue = in_popover(&painted, "Glue");
    ui.click(glue);
    ui.frames(4);
    let [Edit::CreateFx { fx, slot: made }] = &last_edits(&fake)[..] else {
        panic!("one new FX")
    };
    assert_eq!(*made, slot);
    let (_, preset) = &factory_compressors()[3];
    assert_eq!(values(&PresetFx::of(fx)), values(preset));
    assert_eq!(ui.app.view_mut().overlay, None, "the popover closes");
}
