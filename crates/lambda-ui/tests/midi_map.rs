//! The MIDI map form of the Setup screen against the fake engine, on an
//! `egui::Context` without a window: bindings for parameters that are not
//! numbers, scene steps and clear solo.

mod support;

use lambda_model::{
    BusParam, ChannelParam, MidiAction, MidiBinding, MidiChannel, MidiMessage, MidiPattern,
    MuteGroup, MuteGroupId, ParamRef, ParamValue, SceneStep, SourceSide, U7,
};
use lambda_ui::FakeLink;
use lambda_ui::screens::setup::Section;
use support::harness::{Harness, contains, shows};
use support::{KICK, MAIN, demo_show};

fn pattern(message: MidiMessage) -> MidiPattern {
    MidiPattern {
        channel: MidiChannel::new(0).expect("channel 1"),
        message,
    }
}

/// For a switch the form offers Toggle and Set to; for the source only
/// Set to A or B. Learn binds the choice, and the row says what it does.
#[test]
fn the_form_offers_toggle_for_a_switch_and_the_row_names_the_action() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole MIDI page, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.open_setup(Section::Control);
    ui.click_text("Parameter");
    let painted = ui.click_text("polarity");
    for words in ["Toggle", "Set to on", "Set to off"] {
        assert!(shows(&painted, words), "the form lacks {words:?}");
    }
    let cc = pattern(MidiMessage::ControlChange(
        U7::new(20).expect("a CC number"),
    ));
    ui.click_text("Learn");
    fake.send_midi(cc);
    let painted = ui.frames(3);
    let polarity = ParamRef::Channel(KICK, ChannelParam::InvertLeft);
    assert_eq!(
        fake.show().midi.0,
        [MidiBinding {
            pattern: cc,
            action: MidiAction::Toggle(polarity),
        }]
    );
    assert!(contains(&painted, "→ toggle polarity, Kick"));

    let painted = ui.click_text("source");
    assert!(shows(&painted, "Set to A") && shows(&painted, "Set to B"));
    assert!(!shows(&painted, "Toggle"), "a source is not a switch");
    ui.click_text("Set to B");
    let note = pattern(MidiMessage::Note(U7::new(36).expect("a note")));
    ui.click_text("Learn");
    fake.send_midi(note);
    let painted = ui.frames(3);
    assert_eq!(
        fake.show().midi.0[1],
        MidiBinding {
            pattern: note,
            action: MidiAction::SetTo {
                target: ParamRef::Channel(KICK, ChannelParam::Source),
                value: ParamValue::Source(SourceSide::B),
            },
        }
    );
    assert!(contains(&painted, "→ set source to B, Kick"));
}

/// The form offers each scene step beside the recall; Learn binds the one
/// picked, and the row names it.
#[test]
fn the_form_binds_a_scene_step_and_the_row_names_it() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole MIDI page, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.open_setup(Section::Control);
    let painted = ui.click_text("Scene step");
    for words in ["Recall scene", "Go", "Next", "Previous", "Undo"] {
        assert!(shows(&painted, words), "the form lacks {words:?}");
    }
    ui.click_text("Previous");
    let note = pattern(MidiMessage::Note(U7::new(60).expect("a note")));
    ui.click_text("Learn");
    fake.send_midi(note);
    let painted = ui.frames(3);
    assert_eq!(
        fake.show().midi.0,
        [MidiBinding {
            pattern: note,
            action: MidiAction::Scene(SceneStep::Previous),
        }]
    );
    assert!(contains(&painted, "→ Scene: Previous"));
}

/// The parameters come from the model: a stereo bus offers its trim,
/// polarities and delay, and Toggle binds its right polarity.
#[test]
fn the_form_offers_the_bus_parameters_of_the_model() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole MIDI page, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.open_setup(Section::Control);
    ui.click_text("Parameter");
    let painted = ui.click_text("Main");
    for words in ["trim", "polarity", "right polarity", "delay"] {
        assert!(shows(&painted, words), "the form lacks {words:?}");
    }
    let painted = ui.click_text("right polarity");
    assert!(shows(&painted, "Toggle"));
    let cc = pattern(MidiMessage::ControlChange(
        U7::new(21).expect("a CC number"),
    ));
    ui.click_text("Learn");
    fake.send_midi(cc);
    ui.frames(3);
    assert_eq!(
        fake.show().midi.0[0].action,
        MidiAction::Toggle(ParamRef::Bus(MAIN, BusParam::InvertRight))
    );
}

/// The form offers Clear solo, which needs no target; Learn binds it, and
/// the row names it.
#[test]
fn the_form_binds_clear_solo_and_the_row_names_it() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole MIDI page, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.open_setup(Section::Control);
    ui.click_text("Clear solo");
    let note = pattern(MidiMessage::Note(U7::new(70).expect("a note")));
    ui.click_text("Learn");
    fake.send_midi(note);
    let painted = ui.frames(3);
    assert_eq!(
        fake.show().midi.0,
        [MidiBinding {
            pattern: note,
            action: MidiAction::ClearSolo,
        }]
    );
    assert!(contains(&painted, "→ Clear solo"));
}

/// The parameters that no strip holds have their own row: a mute group's
/// switch binds as a toggle, and the binding row names the group.
#[test]
fn the_form_binds_a_mute_group_switch() {
    let mut show = demo_show();
    let band = MuteGroup::new(MuteGroupId::generate(), "Band");
    let id = band.id;
    show.mute_groups.push(band);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    // A window tall enough for the whole MIDI page, so none of it scrolls.
    ui.size = egui::Vec2::new(1920.0, 1800.0);
    ui.open_setup(Section::Control);
    ui.click_text("Parameter");
    let painted = ui.click_text("Groups, monitor and signals");
    // The first rows of the list; the generator and talkback rows are
    // further down the scroll box.
    for words in ["on, Band", "dim, cue", "mono, cue"] {
        assert!(shows(&painted, words), "the form lacks {words:?}");
    }
    let painted = ui.click_text("on, Band");
    assert!(shows(&painted, "Toggle"));
    let note = pattern(MidiMessage::Note(U7::new(40).expect("a note")));
    ui.click_text("Learn");
    fake.send_midi(note);
    ui.frames(3);
    assert_eq!(
        fake.show().midi.0[0].action,
        MidiAction::Toggle(ParamRef::MuteGroup(id))
    );
}
