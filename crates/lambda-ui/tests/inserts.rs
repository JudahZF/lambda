//! The insert row of the strip page and the mixer, against the fake
//! engine: the IN button, the tile states, the insert menu, copy and paste
//! of an FX across strips, the drag of an FX, and the channel step that
//! keeps the insert position.

mod support;

use egui::{Event, Pos2, Vec2};
use lambda_model::{
    Change, Edit, FxId, FxInstance, FxKind, GroupSet, InsertSlot, ParamGroup, ParamRef, ParamValue,
    PluginParamId, Ramp, RecallScope, SceneId, ScopeRule, Show, StripRef, StripSet, Width,
};
use lambda_protocol::{EditorMode, EditorState, FxMeters, MeterFrame, PluginLive, PluginRequest};
use lambda_ui::edits::{paste_settings, settings_fit};
use lambda_ui::fake::fake_plugins;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, last_edits, shows};
use support::{COMP, KEYS, KICK, MON, REVERB, VERB, VOX, demo_show};
use uuid::Uuid;

/// The Strip screen of `strip` with the input selected, so no FX page and
/// no menu shows yet.
fn strip_page(fake: &FakeLink, strip: StripRef) -> (Harness, Vec<Painted>) {
    let mut ui = Harness::new(fake);
    ui.frames(4);
    ui.app.view_mut().select(strip);
    ui.app.view_mut().insert = None;
    let painted = ui.open(Screen::Strip);
    (ui, painted)
}

/// Spec: the strip page's mix column shows with the input card and with
/// an insert card, and follows the mix that is being mixed: the strip's
/// own fader with no mix; picked in its head, a bus, and the strip's send
/// to it ("+ Send" when it has none). A second click on the open insert's
/// block shows the input card.
#[test]
fn the_mix_column_always_shows_and_follows_the_mix() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, painted) = strip_page(&fake, StripRef::Channel(KICK));
    let column = |painted: &[Painted], head: &str| shows(painted, head) && shows(painted, "AFL");
    assert!(
        column(&painted, "Own fader"),
        "the input card and the column"
    );

    ui.click(find(&painted, "Comp").center());
    let painted = ui.frames(40);
    assert_eq!(ui.app.view_mut().insert, Some(1));
    assert!(
        column(&painted, "Own fader"),
        "an insert card and the column"
    );
    ui.click(find(&painted, "Comp").center());
    ui.frames(2);
    assert_eq!(ui.app.view_mut().insert, None, "a second click");

    let painted = ui.click_text("Own fader");
    ui.click(find(&painted, "Aux").center());
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    assert_eq!(ui.app.view_mut().screen, Screen::Strip, "the page stays");
    assert!(column(&painted, "Mix · Aux") && shows(&painted, "send"));

    ui.app.view_mut().select(StripRef::Channel(VOX));
    let painted = ui.frames(2);
    assert!(
        column(&painted, "Mix · Aux") && shows(&painted, "+ Send"),
        "Vox has no send"
    );
}

/// Spec: on a wide strip page the pinned main strip's column shows beside
/// the strip's own mix column, at its right; on a 1280 px page the card
/// keeps the room and it does not.
#[test]
fn a_wide_strip_page_shows_the_pinned_main_fader() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1600.0, 900.0);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.app.view_mut().insert = None;
    let painted = ui.open(Screen::Strip);
    let pinned = find(&painted, "M1 Main");
    assert!(pinned.left() > find(&painted, "Own fader").right());

    ui.size = Vec2::new(1280.0, 800.0);
    let painted = ui.frames(3);
    assert!(!shows(&painted, "M1 Main"));
}

/// A secondary click at `pos`, then frames.
fn secondary_click(ui: &mut Harness, pos: Pos2) -> Vec<Painted> {
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    ui.frame(vec![Event::PointerMoved(pos)]);
    ui.frame(vec![button(true)]);
    ui.frame(vec![button(false)]);
    ui.frames(2)
}

/// The insert menu as it painted: the lines in a popover's width under
/// and right of where it opened.
struct Menu {
    lines: Vec<Painted>,
}

impl Menu {
    /// True if the menu shows `text`.
    fn shows(&self, text: &str) -> bool {
        self.lines.iter().any(|line| line.text == text)
    }

    /// The centre of `text` in the menu.
    fn find(&self, text: &str) -> Pos2 {
        find(&self.lines, text).center()
    }
}

/// Opens the insert menu of the block that paints `label`. The card can
/// paint the same words (an empty position's title), and the blocks stand
/// over the card or beside it, so each place that paints them is tried
/// until one opens the menu (it has Copy, Paste FX or Remove).
fn menu_of(ui: &mut Harness, label: &str) -> Menu {
    let painted = ui.frames(1);
    let places: Vec<Pos2> = (painted.iter())
        .filter(|line| line.text == label)
        .map(|line| line.rect.center())
        .collect();
    assert!(!places.is_empty(), "nothing painted {label:?}");
    for at in places {
        let lines: Vec<Painted> = secondary_click(ui, at)
            .into_iter()
            .filter(|line| {
                line.rect.left() >= at.x
                    && line.rect.right() <= at.x + 360.0
                    && line.rect.top() >= at.y
            })
            .collect();
        let menu = Menu { lines };
        if ["Copy", "Paste FX", "Remove"]
            .iter()
            .any(|word| menu.shows(word))
        {
            return menu;
        }
        ui.key(egui::Key::Escape);
    }
    panic!("no insert menu at {label:?}");
}

/// Clicks `text` in the menu of the block that paints `label`, then runs
/// frames.
fn menu_click(ui: &mut Harness, label: &str, text: &str) -> Vec<Painted> {
    let menu = menu_of(ui, label);
    ui.click(menu.find(text));
    ui.frames(2)
}

/// The number of transactions that the fake committed.
fn transactions(fake: &FakeLink) -> usize {
    fake.history()
        .iter()
        .filter(|delta| matches!(delta.change, Change::Edits(_)))
        .count()
}

/// The FX that the last transaction created, and where.
fn created(fake: &FakeLink) -> (FxInstance, InsertSlot) {
    last_edits(fake)
        .into_iter()
        .find_map(|edit| match edit {
            Edit::CreateFx { fx, slot } => Some((fx, slot)),
            _ => None,
        })
        .expect("the last transaction creates an FX")
}

/// The demo show with Glue Compressor in insert 2 of Vox.
fn plugin_show() -> (Show, FxId) {
    let mut show = demo_show();
    let (plugin, _) = fake_plugins().remove(0);
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
    let id = fx.id;
    show.channels[1].inserts[1] = Some(id);
    show.fx.push(fx);
    (show, id)
}

/// The engine's live state of plug-in `fx` in one frame of detail meters.
fn live(fake: &FakeLink, fx: FxId, editor: EditorState) {
    fake.send_meters(MeterFrame {
        fx: vec![FxMeters {
            fx,
            input: vec![-20.0],
            output: vec![-20.0],
            values: vec![],
            plugin: Some(PluginLive {
                editor,
                texts: vec![],
                params: false,
                touched: None,
                unread: Vec::new(),
                refused: None,
            }),
        }],
        ..MeterFrame::default()
    });
}

/// Spec: a tile's IN button bypasses its FX with one click, and puts it
/// back in with the next, as a parameter set. It does not select the
/// insert and, on a plug-in, a fast second click does not open its
/// editor.
#[test]
fn the_in_button_toggles_bypass_with_one_click() {
    let (show, id) = plugin_show();
    let fake = FakeLink::new(show);
    fake.set_editors(Some(EditorMode::Screen));
    let (mut ui, painted) = strip_page(&fake, StripRef::Channel(VOX));
    let button = find(&painted, "IN").center();
    let before = transactions(&fake);
    ui.click(button);
    ui.frames(2);
    assert!(fake.show().fx(id).unwrap().bypass);
    ui.click(button);
    ui.frames(2);
    assert!(!fake.show().fx(id).unwrap().bypass);
    assert_eq!(transactions(&fake), before, "bypass is not structure");
    assert_eq!(ui.app.view_mut().insert, None, "the insert is not selected");
    assert!(ui.app.view_mut().overlay.is_none());
    assert!(
        !fake
            .plugin_requests()
            .contains(&PluginRequest::OpenEditor(id)),
        "two clicks on IN are not a double-click on the tile"
    );
}

/// Spec: a tile shows the state of its FX in words, in this order:
/// disabled before not running before bypassed; and the safe mark while
/// the recall safes keep the FX safe. A disabled tile keeps the name and
/// has no IN button. (A delay: a kind with no small curve, so the last
/// row holds the word.)
#[test]
fn each_tile_shows_its_state() {
    let runs: Vec<FxKind> = FxKind::ALL
        .into_iter()
        .filter(|kind| *kind != FxKind::Delay)
        .collect();
    let state = |disabled: bool, runs_it: bool, bypass: bool, safe: bool| {
        let mut show = demo_show();
        let comp = show.fx.iter_mut().find(|fx| fx.id == COMP).unwrap();
        *comp = FxInstance::new(COMP, FxKind::Delay, Width::Mono);
        comp.disabled = disabled;
        comp.bypass = bypass;
        if safe {
            show.safes = RecallScope(vec![ScopeRule {
                strips: StripSet::Fx(COMP),
                groups: GroupSet::INSERTS,
            }]);
        }
        let fake = FakeLink::new(show);
        if !runs_it {
            fake.set_fx(&runs);
        }
        strip_page(&fake, StripRef::Channel(KICK)).1
    };
    let painted = state(true, false, true, false);
    assert!(shows(&painted, "Disabled"));
    assert!(shows(&painted, "Delay"), "the name stays");
    assert!(!shows(&painted, "IN"), "a disabled FX has no IN button");
    let painted = state(false, false, true, false);
    assert!(shows(&painted, "Not running"));
    assert!(shows(&painted, "IN"));
    let painted = state(false, true, true, false);
    assert!(shows(&painted, "Bypassed"));
    let painted = state(false, true, false, false);
    assert!(shows(&painted, "Ready"));
    assert!(!shows(&painted, "Safe"));
    let painted = state(false, true, false, true);
    assert!(shows(&painted, "Safe"), "the safe mark");
}

/// Spec: the menu of a built-in FX lists, in order, Bypass, Disable,
/// Copy, Recall safe, the moves and Remove, and nothing that does not
/// apply: no editor, no paste with an empty clipboard, no Update in scenes
/// in a show with no scene. An empty position has Add FX…, and Paste FX
/// once an FX is copied.
#[test]
fn the_menu_lists_what_applies() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    let menu = menu_of(&mut ui, "Comp");
    let order = [
        "Bypass",
        "Disable",
        "Copy",
        "Recall safe",
        "Move left",
        "Move right",
        "Remove",
    ];
    let tops: Vec<f32> = order.iter().map(|row| menu.find(row).y).collect();
    assert!(tops.is_sorted(), "{order:?} in this order: {tops:?}");
    for absent in [
        "Open editor",
        "Close editor",
        "Paste FX",
        "Paste settings",
        "Update in scenes…",
        "Add FX…",
    ] {
        assert!(!menu.shows(absent), "{absent}");
    }

    ui.click(menu.find("Copy"));
    let painted = ui.frames(2);
    assert!(contains(&painted, "Copied Compressor from Kick insert 2"));
    let menu = menu_of(&mut ui, "Insert 4");
    assert!(menu.shows("Add FX…"));
    assert!(menu.shows("Paste FX"));
    assert!(!menu.shows("Bypass"));
}

/// Spec: a plug-in's menu has Open editor while the engine shows editors
/// and the window is closed, Close editor while it is open, and neither
/// when the plug-in has no editor or the engine shows none.
#[test]
fn a_plugin_menu_offers_its_editor() {
    let (show, id) = plugin_show();
    for (editors, state, offered) in [
        (true, EditorState::Closed, Some("Open editor")),
        (true, EditorState::Open, Some("Close editor")),
        (true, EditorState::None, None),
        (false, EditorState::Closed, None),
    ] {
        let fake = FakeLink::new(show.clone());
        fake.set_editors(editors.then_some(EditorMode::Screen));
        let (mut ui, _) = strip_page(&fake, StripRef::Channel(VOX));
        live(&fake, id, state.clone());
        let menu = menu_of(&mut ui, "Glue Compressor");
        for row in ["Open editor", "Close editor"] {
            assert_eq!(menu.shows(row), offered == Some(row), "{state:?}: {row}");
        }
        if let Some(row) = offered {
            ui.click(menu.find(row));
            ui.frames(2);
            let request = match row {
                "Open editor" => PluginRequest::OpenEditor(id),
                _ => PluginRequest::CloseEditor(id),
            };
            assert_eq!(fake.plugin_requests().last(), Some(&request));
        }
    }
}

/// Spec: Disable sends `SetFxDisabled`; a refused Enable shows the
/// engine's reason on the banner, and the FX stays disabled.
#[test]
fn disable_sends_the_edit_and_a_refused_enable_shows_why() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    menu_click(&mut ui, "Comp", "Disable");
    assert_eq!(
        last_edits(&fake),
        [Edit::SetFxDisabled {
            fx: COMP,
            disabled: true
        }]
    );
    assert!(shows(&ui.frames(1), "Disabled"));

    // No room in the budget for the FX to run again.
    fake.set_budget(Some(lambda_ui::fake::cost(&fake.show())));
    let painted = menu_click(&mut ui, "Compressor", "Enable");
    assert!(contains(&painted, "DSP budget"), "the engine's reason");
    assert!(fake.show().fx(COMP).unwrap().disabled);
}

/// Spec: an FX with latency has Latency compensation, `✓` while on; a
/// click sends `SetFxUncompensated`, and then the menu says that the strip
/// arrives late. An FX with no latency has no such entry.
#[test]
fn latency_compensation_is_an_entry_for_an_fx_with_latency() {
    let mut show = demo_show();
    let limiter = FxId(Uuid::from_u128(0x3f));
    show.apply(&[Edit::CreateFx {
        fx: FxInstance::new(limiter, FxKind::Limiter, Width::Mono),
        slot: InsertSlot {
            strip: StripRef::Channel(KICK),
            index: 5,
        },
    }])
    .unwrap();
    let fake = FakeLink::new(show);
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    assert!(!menu_of(&mut ui, "Comp").shows("Latency compensation"));
    ui.key(egui::Key::Escape);
    let menu = menu_of(&mut ui, "Limiter");
    assert!(menu.shows("Latency compensation") && menu.shows("✓"));
    ui.key(egui::Key::Escape);
    menu_click(&mut ui, "Limiter", "Latency compensation");
    assert_eq!(
        last_edits(&fake),
        [Edit::SetFxUncompensated {
            fx: limiter,
            uncompensated: true
        }]
    );
    let menu = menu_of(&mut ui, "Limiter");
    assert!(
        menu.lines
            .iter()
            .any(|line| line.text.contains("arrives late")),
        "the menu says what compensation off costs"
    );
}

/// Spec: Recall safe adds the FX rule to the recall safes, and a second
/// click removes it; the other rules stay as they were.
#[test]
fn recall_safe_adds_and_removes_only_the_fx_rule() {
    let mut show = demo_show();
    let others = vec![
        ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::EMPTY.with(ParamGroup::Pan),
        },
        ScopeRule {
            strips: StripSet::Fx(REVERB),
            groups: GroupSet::INSERTS,
        },
    ];
    show.safes = RecallScope(others.clone());
    let fake = FakeLink::new(show);
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    menu_click(&mut ui, "Comp", "Recall safe");
    let mut safe = others.clone();
    safe.push(ScopeRule {
        strips: StripSet::Fx(COMP),
        groups: GroupSet::INSERTS,
    });
    assert_eq!(fake.show().safes, RecallScope(safe));
    let menu = menu_of(&mut ui, "Comp");
    assert!(menu.shows("✓"), "the check mark");
    ui.click(menu.find("Recall safe"));
    ui.frames(2);
    assert_eq!(fake.show().safes, RecallScope(others));
}

/// Spec: Update in scenes copies the FX's values into every scene that is
/// not locked (an empty list) or into the picked scenes; a locked scene
/// cannot be picked. The popover says how many scenes change, and the
/// banner says what was done. The engine commits the new scene heads.
#[test]
fn update_in_scenes_sends_the_picked_scenes_and_reports_the_counts() {
    const INTRO: SceneId = SceneId(Uuid::from_u128(0x51));
    const VERSE: SceneId = SceneId(Uuid::from_u128(0x52));
    let updated = |fake: &FakeLink| -> Vec<SceneId> {
        (last_edits(fake).into_iter())
            .map(|edit| match edit {
                Edit::PutScene(scene) => scene.id,
                other => panic!("not a new scene head: {other:?}"),
            })
            .collect()
    };
    let mut show = demo_show();
    for (id, number, name) in [(0x51, 1, "Intro"), (0x52, 2, "Verse"), (0x53, 5, "Chorus")] {
        let id = SceneId(Uuid::from_u128(id));
        let scope = RecallScope::everything();
        let scene = show
            .capture_scene(id, number, name, Ramp::ZERO, scope)
            .unwrap();
        show.scenes.push(scene);
    }
    show.scenes[2].locked = true;
    let fake = FakeLink::new(show);
    // An update stores what differs: the bypass, as it is now.
    let bypass = |fake: &FakeLink, on| {
        fake.commit(lambda_model::Change::Sets(vec![lambda_model::ParamSet {
            target: lambda_model::ParamRef::FxBypass(COMP),
            value: lambda_model::ParamValue::Switch(on),
            ramp: None,
        }]));
    };
    bypass(&fake, true);
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    let painted = menu_click(&mut ui, "Compressor", "Update in scenes…");
    assert!(shows(&painted, "Updates 2 scenes, 1 locked scene skipped."));
    ui.click(find(&painted, "Apply").center());
    let painted = ui.frames(2);
    assert_eq!(updated(&fake), [INTRO, VERSE]);
    assert!(contains(
        &painted,
        "Updated 2 scenes, 1 locked scene skipped."
    ));

    // A new bypass, so the second update changes what Verse stores.
    bypass(&fake, false);
    let painted = menu_click(&mut ui, "Comp", "Update in scenes…");
    ui.click(find(&painted, "2 Verse").center());
    let painted = ui.frames(2);
    ui.click(find(&painted, "5 Chorus").center());
    let painted = ui.frames(2);
    assert!(
        shows(&painted, "Updates 1 scene."),
        "a locked scene is not picked"
    );
    ui.click(find(&painted, "Apply").center());
    ui.frames(2);
    assert_eq!(updated(&fake), [VERSE]);
}

/// Spec: Copy on one strip, a step to another strip, then Paste FX: on an
/// empty position it creates the copy at that strip's width; on a filled
/// one it replaces the FX, only after the second click.
#[test]
fn copy_on_one_strip_pastes_on_another() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    menu_click(&mut ui, "Comp", "Copy");
    let next = |ui: &mut Harness| {
        let painted = ui.frames(1);
        let next = painted
            .iter()
            .find(|line| line.text == "›" && line.rect.top() < 140.0)
            .expect("the next strip button")
            .rect
            .center();
        ui.click(next);
        ui.frames(2);
    };
    next(&mut ui);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(VOX)));

    menu_click(&mut ui, "Insert 1", "Paste FX");
    let (fx, slot) = created(&fake);
    assert_eq!((fx.kind, fx.width), (FxKind::Compressor, Width::Mono));
    assert_eq!(
        slot,
        InsertSlot {
            strip: StripRef::Channel(VOX),
            index: 0
        }
    );

    let before = transactions(&fake);
    let painted = menu_click(&mut ui, "Insert 1", "Paste FX");
    assert_eq!(transactions(&fake), before, "the first click only arms it");
    ui.click(find(&painted, "Confirm: replaces this FX").center());
    ui.frames(2);
    let edits = last_edits(&fake);
    assert_eq!(edits[0], Edit::RemoveFx(fx.id));
    assert!(matches!(&edits[1], Edit::CreateFx { slot: at, .. } if *at == slot));

    next(&mut ui);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(KEYS)));
    menu_click(&mut ui, "Insert 1", "Paste FX");
    assert_eq!(created(&fake).0.width, Width::Stereo, "the strip's width");
}

/// Spec: Paste settings shows only for an FX of the copied kind, sets its
/// values as parameter sets, and changes no structure.
#[test]
fn paste_settings_needs_the_same_kind() {
    const SECOND: FxId = FxId(Uuid::from_u128(0x33));
    let mut show = demo_show();
    let threshold = FxKind::Compressor.params()[0];
    show.fx[0].params.0.insert(threshold.id, -30.0);
    show.channels[1].inserts[0] = Some(SECOND);
    show.fx
        .push(FxInstance::new(SECOND, FxKind::Compressor, Width::Mono));
    let fake = FakeLink::new(show);
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    menu_click(&mut ui, "Comp", "Copy");

    ui.app.view_mut().select(StripRef::Bus(VERB));
    ui.frames(2);
    let menu = menu_of(&mut ui, "Reverb");
    assert!(menu.shows("Paste FX"));
    assert!(!menu.shows("Paste settings"), "another kind");
    ui.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);

    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.frames(2);
    let before = transactions(&fake);
    menu_click(&mut ui, "Comp", "Paste settings");
    let pasted = fake.show();
    let value = pasted.fx(SECOND).unwrap().params.value(&threshold);
    assert!((value - -30.0).abs() < 1e-6, "the copied value: {value}");
    assert_eq!(transactions(&fake), before, "no structure changes");
}

/// Spec: plug-in settings fit only the same plug-in class on the same
/// platform, whatever its name; they carry the stored state as
/// `SetPluginState` and the plug-in's values as sets.
#[test]
fn plugin_settings_fit_by_class_not_name() {
    let mut plugins = fake_plugins();
    let (glue, _) = plugins.remove(0);
    let (other, _) = plugins.remove(0);
    let mut copied = FxInstance::plugin(FxId::generate(), Width::Mono, glue.clone());
    let data = copied.plugin.as_mut().unwrap();
    // The mirror holds states by reference, as the engine sends them.
    let state = lambda_model::PluginState::named(lambda_model::StateRef::of(&[1, 2, 3]));
    data.state = state.clone();
    data.values.0.insert(PluginParamId(1), 0.25);
    let copy = lambda_model::PresetFx::of(&copied);

    let mut renamed = glue;
    renamed.name = "Glue Compressor 2".to_owned();
    let target = FxInstance::plugin(FxId::generate(), Width::Stereo, renamed);
    assert!(settings_fit(&target, &copy), "a new name, the same class");
    let changes = paste_settings(&target, &copy).unwrap();
    assert_eq!(
        changes.edits,
        [Edit::SetPluginState {
            fx: target.id,
            state,
        }]
    );
    assert!(changes.sets.iter().any(|set| set.target
        == ParamRef::Plugin(target.id, PluginParamId(1))
        && set.value == ParamValue::Number(0.25)));

    let different = FxInstance::plugin(FxId::generate(), Width::Mono, other);
    assert!(!settings_fit(&different, &copy));
    let built_in = FxInstance::new(FxId::generate(), FxKind::Compressor, Width::Mono);
    assert!(!settings_fit(&built_in, &copy));
}

/// Spec: a block drags onto an FX of its strip, and the two swap with one
/// `MoveFx`, so a strip with no free position can swap too. The target
/// says "Swap" during the drag. A press that moves less than the drag
/// threshold is a tap: it selects the insert.
#[test]
fn a_drag_onto_an_fx_swaps_and_a_short_one_is_a_tap() {
    const GATE: FxId = FxId(Uuid::from_u128(0x34));
    let mut show = demo_show();
    show.channels[0].inserts[0] = Some(GATE);
    show.fx
        .push(FxInstance::new(GATE, FxKind::Gate, Width::Mono));
    let fake = FakeLink::new(show);
    let (mut ui, painted) = strip_page(&fake, StripRef::Channel(KICK));
    let comp = find(&painted, "Comp").center();

    let before = transactions(&fake);
    ui.drag(comp, comp + Vec2::new(3.0, 0.0), 2, false);
    // The open card takes the page's width, so the blocks move.
    let painted = ui.frames(2);
    assert_eq!(transactions(&fake), before, "a tap moves nothing");
    assert_eq!(ui.app.view_mut().insert, Some(1), "a tap selects");

    let comp = find(&painted, "Comp").center();
    let gate = find(&painted, "Gate").center();
    ui.drag(comp, gate, 8, true);
    find(&ui.frames(1), "Swap");
    ui.release(gate);
    ui.frames(2);
    assert_eq!(last_edits(&fake).len(), 1);
    assert_eq!(
        fake.show().channel(KICK).unwrap().inserts[..2],
        [Some(COMP), Some(GATE)]
    );
    assert_eq!(
        ui.app.view_mut().insert,
        Some(0),
        "the dragged FX stays selected"
    );
}

/// Spec: with Alt (Option) held, a drag copies the FX onto an empty
/// position, as Copy then Paste FX: the source stays.
#[test]
fn an_alt_drag_copies() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, painted) = strip_page(&fake, StripRef::Channel(KICK));
    let from = find(&painted, "Comp").center();
    let to = find(&painted, "Insert 4").center();
    ui.modifiers = egui::Modifiers::ALT;
    ui.drag(from, to, 8, false);
    ui.modifiers = egui::Modifiers::NONE;
    ui.frames(2);
    let (fx, slot) = created(&fake);
    assert_eq!(fx.kind, FxKind::Compressor);
    assert_eq!(
        slot,
        InsertSlot {
            strip: StripRef::Channel(KICK),
            index: 3
        }
    );
    assert_eq!(fake.show().channel(KICK).unwrap().inserts[1], Some(COMP));
}

/// Spec: on the mixer, an insert slot drags onto an empty slot of
/// another strip of the same width: one `MoveFx`.
#[test]
fn a_mixer_slot_drags_to_another_strip() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    let from = find(&painted, "Comp").center();
    let mut adds: Vec<Pos2> = painted
        .iter()
        .filter(|line| line.text == "+ FX" && line.rect.top() < 840.0)
        .map(|line| line.rect.center())
        .collect();
    adds.sort_by(|a, b| a.x.total_cmp(&b.x));
    // Kick's first column, then Vox's; a narrow column says "+ FX".
    ui.drag(from, adds[1], 8, false);
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::MoveFx {
            fx: COMP,
            slot: InsertSlot {
                strip: StripRef::Channel(VOX),
                index: 0
            }
        }]
    );
}

/// Spec: a step to the previous or next strip, by the header's › or the
/// arrow keys, keeps the selected insert position: the page shows that
/// position of the new strip, here empty.
#[test]
fn a_channel_step_keeps_the_insert_position() {
    let fake = FakeLink::new(demo_show());
    let (mut ui, _) = strip_page(&fake, StripRef::Channel(KICK));
    ui.app.view_mut().insert = Some(1);
    let painted = ui.frames(2);
    assert!(contains(&painted, "Insert 2 · Kick"));
    let next = painted
        .iter()
        .find(|line| line.text == "›" && line.rect.top() < 140.0)
        .unwrap()
        .rect
        .center();
    ui.click(next);
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(VOX)));
    assert_eq!(ui.app.view_mut().insert, Some(1));
    assert!(contains(&painted, "No FX in this position."));
    ui.key(egui::Key::ArrowLeft);
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(KICK)));
    assert!(contains(&painted, "Insert 2 · Kick"), "the page opens");
}
