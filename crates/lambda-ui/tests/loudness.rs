//! The metered taps in the UI: the Loudness part of the Meters screen
//! draws each tap's numbers, bars and goniometer and sends its requests;
//! the main bus column shows the short-term loudness and the correlation;
//! the UI subscribes to them only when the engine offers them.

mod support;

use lambda_model::{Edit, LoudnessTap, MeterTap, StripRef};
use lambda_protocol::{Goniometer, LoudnessAction, LoudnessMeter, LoudnessSupport, MeterFrame};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, contains, last_edits, shows};
use support::{MAIN, VOX, demo_show};

/// The metered-tap meters of a PC engine.
const LOUDNESS: LoudnessSupport = LoudnessSupport {
    taps: 4,
    goniometer_pairs: 256,
};

const MAIN_TAP: LoudnessTap = LoudnessTap {
    strip: StripRef::Bus(MAIN),
    tap: MeterTap::PostFader,
};

/// The demo show with main metered after its fader, on an engine with or
/// without the meters; the UI settled on the mixer.
fn start(loudness: Option<LoudnessSupport>) -> (FakeLink, Harness) {
    let mut show = demo_show();
    show.loudness.taps.push(MAIN_TAP);
    let fake = FakeLink::new(show);
    fake.set_loudness(loudness);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    (fake, ui)
}

/// A frame with main's meters and its goniometer.
fn frame() -> MeterFrame {
    MeterFrame {
        loudness: vec![LoudnessMeter {
            tap: MAIN_TAP,
            momentary: -22.0,
            short_term: -23.4,
            integrated: -23.0,
            range: 6.5,
            true_peak: vec![-1.5, -2.0],
            true_peak_max: vec![-0.8, -1.1],
            correlation: Some(0.75),
            running: true,
            dropped: 0,
        }],
        goniometer: Some(Goniometer {
            tap: MAIN_TAP,
            pairs: vec![100, 100, 156, 156, 60, 40],
        }),
        ..MeterFrame::default()
    }
}

/// The Loudness part: the tap's name, its numbers in LUFS, LU and dBTP,
/// the marks and the goniometer's tap; Reset and Stop send their requests;
/// Meter adds the selected strip at the tap choice; a target is a show
/// edit.
#[test]
fn the_loudness_part_draws_a_tap_and_sends_its_requests() {
    let (fake, mut ui) = start(Some(LOUDNESS));
    ui.open(Screen::Meters);
    fake.send_meters(frame());
    let painted = ui.frames(2);
    assert!(shows(&painted, "Loudness"));
    let named = painted
        .iter()
        .filter(|line| line.text == "M1 Main · Post fader");
    assert_eq!(named.count(), 2, "the tap row and the goniometer's caption");
    assert!(contains(
        &painted,
        "M -22.0  S -23.4  I -23.0 LUFS   LRA 6.5 LU"
    ));
    assert!(contains(
        &painted,
        "TP -1.5 / -2.0 dBTP   max -0.8   Corr +0.75"
    ));
    assert!(shows(&painted, "Running") && shows(&painted, "Target: none"));
    assert!(!contains(&painted, "SPL"), "LUFS is not a sound level");
    let subscription = fake.subscription().expect("subscribed");
    assert!(subscription.loudness);
    assert_eq!(subscription.goniometer, Some(MAIN_TAP));

    ui.click_in_row("M1 Main · Post fader", "Reset");
    ui.click_in_row("M1 Main · Post fader", "Stop");
    let actions: Vec<LoudnessAction> = (fake.loudness_requests().iter())
        .map(|request| {
            assert_eq!(request.tap, MAIN_TAP);
            request.action
        })
        .collect();
    assert_eq!(actions, [LoudnessAction::Reset, LoudnessAction::Stop]);

    ui.click_text("Target: none");
    ui.frames(2);
    assert!(matches!(
        last_edits(&fake).as_slice(),
        [Edit::SetLoudnessMarks(marks)] if marks.target_lufs == Some(-23.0)
    ));

    ui.app.view_mut().select(StripRef::Channel(VOX));
    let painted = ui.frames(2);
    assert!(shows(&painted, "Meter 02 Vox · Post fader"));
    ui.click_text("Meter 02 Vox · Post fader");
    ui.frames(2);
    let vox = LoudnessTap {
        strip: StripRef::Channel(VOX),
        tap: MeterTap::PostFader,
    };
    assert_eq!(fake.show().loudness.taps, [MAIN_TAP, vox]);
}

/// The main bus column shows the short-term loudness of its metered tap
/// on the mixer. An engine without the meters gets no such subscription,
/// and neither screen shows loudness.
#[test]
fn the_main_column_reads_short_term_loudness_only_with_the_meters() {
    let (fake, mut ui) = start(Some(LOUDNESS));
    ui.open(Screen::Mixer);
    fake.send_meters(frame());
    let painted = ui.frames(2);
    assert!(shows(&painted, "S -23.4"), "short-term on the main column");

    let (fake, mut ui) = start(None);
    let painted = ui.open(Screen::Meters);
    assert!(!shows(&painted, "Loudness"));
    let subscription = fake.subscription().expect("subscribed");
    assert!(!subscription.loudness && subscription.goniometer.is_none());
    let painted = ui.open(Screen::Mixer);
    assert!(!contains(&painted, "S -"));
}
