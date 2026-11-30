//! The soft key bar and its editor: keys show their label, keyboard key
//! and state; a press sends the request of its action or turns on a mix;
//! the editor adds a key with a target picked from the show and removes
//! one in two steps; a show with no key has only the entry.

mod support;

use lambda_model::{
    Channel, ChannelId, ChannelParam, DELAY_TEMPO, Dca, DcaId, Edit, FxId, FxInstance, FxKind,
    LayerItem, LayerSize, MidiAction, MuteGroup, MuteGroupId, ParamRef, ParamValue, Ramp,
    RecallScope, SceneId, SceneStep, Show, SoftKey, SoftKeyAction, SoftKeyId, Solo, StripRef,
    Width,
};
use lambda_ui::{FakeLink, Overlay, Screen};
use support::harness::{Harness, Painted, contains, find, last_edits, shows};
use support::{KEYS, KICK, MON, VOX, demo_show};
use uuid::Uuid;

const DRUMS: DcaId = DcaId(Uuid::from_u128(0x91));
const BAND: MuteGroupId = MuteGroupId(Uuid::from_u128(0x93));
const INTRO: SceneId = SceneId(Uuid::from_u128(0x51));
const VERSE: SceneId = SceneId(Uuid::from_u128(0x52));

fn key(n: u128, label: &str, action: SoftKeyAction) -> SoftKey {
    SoftKey {
        id: SoftKeyId(Uuid::from_u128(0x700 + n)),
        label: label.to_owned(),
        colour: None,
        action,
    }
}

/// The demo show with a band mute group (Vox), scenes 1 Intro and 2 Verse
/// with Verse next, and `keys`.
fn show(keys: Vec<SoftKey>) -> Show {
    let mut show = demo_show();
    let mut band = MuteGroup::new(BAND, "Band");
    band.members.push(StripRef::Channel(VOX));
    show.mute_groups.push(band);
    for (id, number, name) in [(INTRO, 1, "Intro"), (VERSE, 2, "Verse")] {
        let scene = show
            .capture_scene(id, number, name, Ramp::ZERO, RecallScope::everything())
            .unwrap();
        show.scenes.push(scene);
    }
    show.pointers.next = Some(VERSE);
    show.soft_keys = keys;
    show.validate().expect("the fixture is valid");
    show
}

/// The centre of the soft key whose name is `name`: the leftmost such text
/// in the bar, over the name bar. The scene block's Go is at the bar's
/// right end.
fn key_at(painted: &[Painted], name: &str) -> egui::Pos2 {
    painted
        .iter()
        .filter(|line| line.text == name && (900.0..990.0).contains(&line.rect.top()))
        .map(|line| line.rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap_or_else(|| panic!("no soft key {name:?}"))
}

/// The centre of the scene block's Go: the rightmost `Go` of the bar.
fn bar_go(painted: &[Painted]) -> egui::Pos2 {
    painted
        .iter()
        .filter(|line| line.text == "Go" && (900.0..990.0).contains(&line.rect.top()))
        .map(|line| line.rect.center())
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap_or_else(|| panic!("no Go on the bar"))
}

/// Each key shows its label, or a name made from its action, its keyboard
/// key, and its state in words.
#[test]
fn the_bar_draws_each_key_with_its_label_key_and_state() {
    let fake = FakeLink::new(show(vec![
        key(
            1,
            "Band out",
            SoftKeyAction::Control(MidiAction::Toggle(ParamRef::MuteGroup(BAND))),
        ),
        key(
            2,
            "",
            SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)),
        ),
        key(3, "", SoftKeyAction::ClearSolo),
    ]));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    for text in [
        "Band out",
        "F1",
        "Off",
        "Go",
        "F2",
        "Clear solo",
        "F3",
        "No solo",
    ] {
        assert!(shows(&painted, text), "{text}");
    }
    assert!(!shows(&painted, "F4"), "a key per soft key, and no more");
}

/// A mute group key sends the toggle, and then reads On.
#[test]
fn a_mute_group_key_sends_the_toggle() {
    let fake = FakeLink::new(show(vec![key(
        1,
        "Band out",
        SoftKeyAction::Control(MidiAction::Toggle(ParamRef::MuteGroup(BAND))),
    )]));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    ui.click(key_at(&painted, "Band out"));
    let painted = ui.frames(2);
    assert!(fake.show().mute_group(BAND).unwrap().on);
    assert!(shows(&painted, "On"));
}

/// A Go key names the next scene and recalls it, as Go on the Scenes
/// screen does.
#[test]
fn a_go_key_names_the_next_scene_and_sends_go() {
    let fake = FakeLink::new(show(vec![key(
        1,
        "",
        SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)),
    )]));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Patch);
    assert!(shows(&painted, "2 Verse"), "on every screen");
    ui.click(key_at(&painted, "Go"));
    ui.frames(2);
    assert_eq!(fake.show().pointers.last, Some(VERSE), "Go recalled Verse");
}

/// Finding A5: a Go key waits while a scene request waits for its answer,
/// as Go on the Scenes screen does, so a second press on a slow link sends
/// no stale Go that fails.
#[test]
fn a_go_key_waits_for_the_answer_to_the_first_press() {
    let fake = FakeLink::new(show(vec![key(
        1,
        "",
        SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)),
    )]));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    fake.hold(true);
    let go = key_at(&painted, "Go");
    ui.click(go);
    let painted = ui.frames(1);
    assert!(shows(&painted, "2 Verse · waiting"));
    ui.click(go);
    fake.hold(false);
    ui.frames(2);
    assert_eq!(fake.show().pointers.last, Some(VERSE));
    assert!(ui.app.session().mirror().notice().is_none(), "no stale Go");
}

/// Go at the right end of the bar names the next scene on every screen and
/// recalls it by the Scenes screen's rule: while a scene request waits for
/// its answer, Go waits too, so a second press sends no stale Go. A client
/// that may not recall scenes has no scene block.
#[test]
fn go_on_the_bar_recalls_the_next_scene_by_the_scenes_rule() {
    let fake = FakeLink::new(show(vec![key(1, "", SoftKeyAction::ClearSolo)]));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Patch);
    assert!(shows(&painted, "Next scene") && shows(&painted, "Verse"));
    fake.hold(true);
    let go = bar_go(&painted);
    ui.click(go);
    let painted = ui.frames(1);
    assert!(shows(&painted, "Next scene · waiting"));
    ui.click(go);
    fake.hold(false);
    ui.frames(2);
    assert_eq!(fake.show().pointers.last, Some(VERSE), "Go recalled Verse");
    assert!(ui.app.session().mirror().notice().is_none(), "no stale Go");

    fake.set_access(lambda_protocol::Access::View);
    let painted = ui.frames(3);
    assert!(!shows(&painted, "Next scene"), "a view client has no Go");
}

/// Tap tempo: the key shows the Delays' tempo; from the second tap of a
/// count, one request puts every Delay of the show on the tapped tempo.
#[test]
fn a_tap_tempo_key_puts_every_delay_on_the_tapped_tempo() {
    let delays = [FxId(Uuid::from_u128(0x35)), FxId(Uuid::from_u128(0x36))];
    let mut fixture = show(vec![key(1, "", SoftKeyAction::TapTempo)]);
    // Two Delays on the FX return, after its reverb.
    for (fx, at) in delays.into_iter().zip([1, 2]) {
        fixture
            .fx
            .push(FxInstance::new(fx, FxKind::Delay, Width::Stereo));
        fixture.buses[2].inserts[at] = Some(fx);
    }
    fixture
        .validate()
        .expect("the fixture with delays is valid");
    let fake = FakeLink::new(fixture);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    assert!(shows(&painted, "120.0 BPM"));
    let tap = key_at(&painted, "Tap tempo");
    for _ in 0..4 {
        ui.click(tap);
        ui.time += 0.6 - 3.0 / 60.0;
    }
    let painted = ui.frames(2);
    let tempo = |fx| {
        fake.show()
            .param(&ParamRef::Fx(fx, DELAY_TEMPO))
            .map(|(value, _)| value)
    };
    for fx in delays {
        assert_eq!(tempo(fx), Ok(ParamValue::Number(100.0)));
    }
    assert!(shows(&painted, "100.0 BPM"));
}

/// Clear solo sends the one request; with no solo it is off.
#[test]
fn a_clear_solo_key_sends_clear_solo() {
    let mut fixture = show(vec![key(1, "", SoftKeyAction::ClearSolo)]);
    fixture.channels[0].solo = Solo::Pfl;
    let fake = FakeLink::new(fixture);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    assert!(shows(&painted, "Solo · 1"));
    ui.click(key_at(&painted, "Clear solo"));
    let painted = ui.frames(2);
    assert_eq!(fake.clear_solos(), 1);
    assert!(shows(&painted, "No solo"));
}

/// A mix key turns mix mode on for its bus, from any screen, and a second
/// press ends it.
#[test]
fn a_mix_key_turns_mix_mode_on() {
    let fake = FakeLink::new(show(vec![key(
        1,
        "",
        SoftKeyAction::Mix(LayerItem::Bus(MON)),
    )]));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Scenes);
    ui.click(key_at(&painted, "Mix Aux"));
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    assert_eq!(ui.app.view_mut().screen, Screen::Mixer);
    assert!(contains(&painted, "Mix · Aux"), "the top bar names the mix");
    ui.click(key_at(&painted, "Mix Aux"));
    ui.frames(2);
    assert_eq!(ui.app.view_mut().mix, None);
}

/// A show with no soft key has no bar: only the "Soft keys…" entry in the
/// top bar, which opens the editor.
#[test]
fn a_show_with_no_key_shows_the_entry_and_no_bar() {
    let fake = FakeLink::new(show(Vec::new()));
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let entries = painted.iter().filter(|p| p.text == "Soft keys…").count();
    assert_eq!(entries, 1);
    assert!(!shows(&painted, "F1"));
    ui.click_text("Soft keys…");
    let painted = ui.frames(1);
    assert!(matches!(
        ui.app.view_mut().overlay,
        Some((Overlay::SoftKeys, _))
    ));
    assert!(shows(&painted, "No soft keys yet."));
}

/// The editor adds a key whose target the operator picks from the show
/// (an object, then its switch) in one edit; Remove needs a second click.
#[test]
fn the_editor_adds_a_picked_key_and_removes_one_in_two_steps() {
    let fake = FakeLink::new(show(Vec::new()));
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole editor, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1600.0);
    ui.open(Screen::Mixer);
    ui.click_text("Soft keys…");
    let painted = ui.click_text("+ Add key");
    // The editor draws over the mixer, whose column heads name Kick too:
    // its own Kick is the last one painted.
    let kick = (painted.iter().rev())
        .find(|line| line.text == "Kick")
        .expect("the editor lists Kick")
        .rect
        .center();
    ui.click(kick);
    let painted = ui.frames(2);
    assert!(shows(&painted, "Toggle mute, Kick"), "Kick's switches");
    ui.click_text("Toggle mute, Kick");
    ui.click_text("Add key");
    ui.frames(2);
    let mute = ParamRef::Channel(KICK, ChannelParam::Mute);
    let edits = last_edits(&fake);
    assert!(
        matches!(
            &edits[..],
            [Edit::PutSoftKey { key, at: 0 }]
                if key.action == SoftKeyAction::Control(MidiAction::Toggle(mute))
                    && key.label.is_empty()
        ),
        "{edits:?}"
    );
    let painted = ui.frames(2);
    assert!(shows(&painted, "Kick mute"), "the key is on the bar");

    // The editor stays open after Add key. Esc closes it; the bar's own
    // entry opens it again. Pick the key, then Remove.
    ui.key(egui::Key::Escape);
    assert!(ui.app.view_mut().overlay.is_none());
    let entry = find(&painted, "Soft keys…").center();
    ui.click(entry);
    ui.click_text("F1  Kick mute");
    ui.click_text("Remove");
    assert_eq!(fake.show().soft_keys.len(), 1, "one click only arms it");
    ui.click_text("Confirm remove");
    ui.frames(2);
    assert!(fake.show().soft_keys.is_empty());
}

/// Spill on a DCA's column shows exactly its members, in show order and
/// page by page (Page Down steps the pages); the top bar names it. Esc
/// ends the spill before it ends a mix.
#[test]
fn spill_shows_the_dca_members_and_esc_ends_it_before_the_mix() {
    let mut fixture = show(Vec::new());
    fixture.layers.size = LayerSize::Eight;
    let mut drums = Dca::new(DRUMS, "Drums");
    // Listed out of show order: the spill shows them in show order.
    drums.members = vec![StripRef::Channel(KEYS), StripRef::Channel(KICK)];
    for n in 1..=8 {
        let id = ChannelId(Uuid::from_u128(0x600 + n));
        let tom = Channel::new(id, format!("Tom {n}"), Width::Mono);
        fixture.channels.push(tom);
        drums.members.push(StripRef::Channel(id));
    }
    fixture.dcas.push(drums);
    let fake = FakeLink::new(fixture);
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    // The group layer is the last automatic layer.
    ui.app.view_mut().layer = usize::MAX;
    let painted = ui.frames(3);
    ui.click(find(&painted, "Spill").center());
    let painted = ui.frames(2);
    assert_eq!(ui.app.view_mut().spill.map(|spill| spill.dca), Some(DRUMS));
    assert!(contains(&painted, "Spill · Drums"), "the top bar names it");
    // Page 1: Kick, Keys, Tom 1 to Tom 6, in show order.
    assert!(find(&painted, "Kick").left() < find(&painted, "Keys").left());
    assert!(find(&painted, "Keys").left() < find(&painted, "Tom 1").left());
    for name in ["Tom 6", "1/2"] {
        assert!(shows(&painted, name), "{name}");
    }
    for name in ["Vox", "Tom 7"] {
        assert!(!shows(&painted, name), "{name} is not on page 1");
    }
    let painted = ui.key(egui::Key::PageDown);
    for name in ["Tom 7", "Tom 8", "2/2"] {
        assert!(shows(&painted, name), "{name}");
    }
    assert!(!shows(&painted, "Kick"));

    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    ui.key(egui::Key::Escape);
    assert_eq!(ui.app.view_mut().spill, None, "Esc ends the spill first");
    assert_eq!(ui.app.view_mut().mix, Some(StripRef::Bus(MON)));
    ui.key(egui::Key::Escape);
    assert_eq!(ui.app.view_mut().mix, None);
}
