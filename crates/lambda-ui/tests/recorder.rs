//! The Recorder screen against the fake engine.

mod support;

use egui::Vec2;
use lambda_protocol::{
    EngineMessage, FileKind, HostRequest, RecorderRequest, RecorderState, Recording, RecordingFile,
    SampleFormat,
};
use lambda_ui::{FakeLink, Screen};
use support::demo_show;
use support::harness::Harness;

/// Finding U9 (round 7): the track meters of a 64-track take wrap into rows
/// on a phone, so the last eight (numbered 57) show in the window too.
#[test]
fn the_track_meters_wrap_on_a_phone() {
    let fake = FakeLink::new(demo_show());
    fake.push(EngineMessage::Recorder(Box::new(RecorderState {
        tracks: 64,
        recording: Some(Recording {
            file: Some("take.wav".into()),
            tracks: 64,
            format: SampleFormat::Int24,
            frames: 48_000,
            dropped: 0,
            levels: vec![0.5; 64],
        }),
        ..RecorderState::default()
    })));
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(390.0, 844.0);
    ui.frames(4);
    let painted = ui.open(Screen::Recorder);
    let last = (painted.iter()).find(|line| line.text == "57" && line.shown);
    assert!(
        last.is_some_and(|line| line.rect.right() <= 390.0),
        "track 57's meter shows on a phone"
    );
}

/// Finding D9 (pass 8): a file with no audio says so on its row, and its
/// Load is off: no click on it or on the row asks the player to load it.
#[test]
fn a_file_with_no_audio_cannot_load() {
    let fake = FakeLink::new(demo_show());
    fake.push(EngineMessage::Recorder(Box::new(RecorderState {
        tracks: 8,
        players: 8,
        files: vec![RecordingFile {
            name: "empty.wav".into(),
            tracks: 8,
            rate: 48_000,
            format: SampleFormat::Int24,
            frames: 0,
            bytes: 44,
            lost: 0,
            kind: FileKind::Wav,
        }],
        ..RecorderState::default()
    })));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Recorder);
    assert!(
        (painted.iter()).any(|line| line.text.ends_with("· no audio") && line.shown),
        "the row says it has no audio"
    );
    ui.click_in_row("empty.wav", "Load");
    ui.click_text("empty.wav");
    let loads = (fake.host_requests().into_iter())
        .filter(|request| matches!(request, HostRequest::Recorder(RecorderRequest::Load(_))))
        .count();
    assert_eq!(loads, 0, "nothing asks to load it");
}
