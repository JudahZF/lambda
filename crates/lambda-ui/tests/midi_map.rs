//! The MIDI map form of the Setup screen against the fake engine, on an
//! `egui::Context` without a window: bindings for parameters that are not
//! numbers.

mod support;

use lambda_model::{
    ChannelParam, MidiAction, MidiBinding, MidiChannel, MidiMessage, MidiPattern, ParamRef,
    ParamValue, SourceSide, U7,
};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, contains, shows};
use support::{KICK, demo_show};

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
    ui.open(Screen::Setup);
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
