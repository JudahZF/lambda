//! The Width row of Strip settings: a change asks first, says what it does
//! to the patch, then sends one `SetWidth`. A refusal shows its reason.
//! Headless, against the fake engine.

mod support;

use lambda_model::{
    DirectTap, Edit, InputPatch, IoChannel, OutputPatch, OutputSource, Show, SourceSide, StripRef,
    Width,
};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, contains, last_edits, shows};
use support::{KICK, VOX, demo_show};

/// The demo show with Kick on In 1 and a direct output of Kick at `out`.
fn patched(out: u16) -> Show {
    let mut show = demo_show();
    show.patch.inputs.push(InputPatch {
        channel: KICK,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: KICK,
            tap: DirectTap::PreFader,
        },
        output: IoChannel(out),
        group: None,
    });
    show.validate().unwrap();
    show
}

/// Opens Strip settings of Kick.
fn kick_settings(fake: &FakeLink) -> Harness {
    let mut ui = Harness::new(fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(KICK));
    ui.open(Screen::Strip);
    ui.click_text("Strip settings…");
    ui
}

/// The first click on the other width sends nothing and says what the
/// change does; Confirm sends one transaction with `SetWidth`, and the
/// strip page's width chip follows.
#[test]
fn a_width_change_asks_first_then_sends_one_set_width() {
    let fake = FakeLink::new(patched(2));
    let mut ui = kick_settings(&fake);
    let before = fake.history().len();
    assert!(shows(&ui.frames(1), "mono"), "the header chip says mono");
    assert!(!shows(&ui.frames(1), "stereo"));
    let painted = ui.click_text("Stereo");
    assert_eq!(
        fake.history().len(),
        before,
        "the first click sends nothing"
    );
    assert!(shows(
        &painted,
        "Its processing starts again. In 1 becomes In 1–2, Out 3 becomes Out 3–4."
    ));
    ui.click_text("Confirm stereo");
    assert_eq!(fake.history().len(), before + 1, "one transaction");
    assert_eq!(
        last_edits(&fake),
        [Edit::SetWidth {
            strip: StripRef::Channel(KICK),
            width: Width::Stereo,
        }]
    );
    assert_eq!(fake.show().channel(KICK).unwrap().width, Width::Stereo);
    let painted = ui.frames(2);
    assert!(!contains(&painted, "Confirm stereo"), "the change is done");
    assert!(shows(&painted, "stereo"), "the header chip says stereo");
}

/// A width change that the engine refuses shows its reason, and the show
/// stays: Kick's direct output at Out 1 would need Out 2, which Vox feeds.
#[test]
fn a_refused_width_change_shows_its_reason() {
    let mut show = patched(0);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: VOX,
            tap: DirectTap::PreFader,
        },
        output: IoChannel(1),
        group: None,
    });
    let fake = FakeLink::new(show.clone());
    let mut ui = kick_settings(&fake);
    ui.click_text("Stereo");
    let painted = ui.click_text("Confirm stereo");
    assert!(contains(&painted, "Not valid"));
    assert!(contains(&painted, "Out 2 has two sources"));
    assert_eq!(fake.show(), show);
}
