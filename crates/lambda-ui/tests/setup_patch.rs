//! The Setup and Patch screens against the fake engine, on an
//! `egui::Context` without a window: host settings, the rate, port names
//! and the patch matrix.
//!
//! The harness is a copy of the minimum of `tests/ui.rs`.

use egui::{Event, Pos2, RawInput, Rect, Shape, Vec2};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, Channel, ChannelId, ClockSource, Edit, InputPatch,
    InsertCount, IoChannel, SampleRate, Show, ShowId, SourceSide, Width,
};
use lambda_protocol::{HostChange, HostRequest};
use lambda_ui::fake::LOCAL_DEVICE;
use lambda_ui::{FakeLink, LambdaApp, Screen};
use uuid::Uuid;

const KICK: ChannelId = ChannelId(Uuid::from_u128(0x11));
const KEYS: ChannelId = ChannelId(Uuid::from_u128(0x12));
const MAIN: BusId = BusId(Uuid::from_u128(0x21));

/// A headless UI on a fake engine.
struct Harness {
    ctx: egui::Context,
    app: LambdaApp,
    time: f64,
}

/// One painted line of text and where it is.
struct Painted {
    text: String,
    rect: Rect,
}

impl Harness {
    fn new(fake: &FakeLink) -> Self {
        let ctx = egui::Context::default();
        let app = LambdaApp::new(&ctx, Box::new(fake.clone()), None);
        Self {
            ctx,
            app,
            time: 0.0,
        }
    }

    fn open(&mut self, screen: Screen) -> Vec<Painted> {
        self.app.view_mut().screen = screen;
        self.frames(3)
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<Painted> {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 920.0))),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let output = self.ctx.run_ui(input, |ui| self.app.frame(ui));
        let mut painted = Vec::new();
        for clipped in output.shapes {
            collect(&clipped.shape, &mut painted);
        }
        painted
    }

    fn frames(&mut self, count: usize) -> Vec<Painted> {
        (0..count)
            .map(|_| self.frame(Vec::new()))
            .last()
            .unwrap_or_default()
    }

    fn click(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }

    fn click_text(&mut self, text: &str) -> Vec<Painted> {
        let painted = self.frames(1);
        self.click(find(&painted, text).center());
        self.frames(2)
    }
}

fn collect(shape: &Shape, out: &mut Vec<Painted>) {
    match shape {
        Shape::Text(text) => out.push(Painted {
            text: text.galley.job.text.clone(),
            rect: text.galley.rect.translate(text.pos.to_vec2()),
        }),
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
        _ => {}
    }
}

fn contains(painted: &[Painted], needle: &str) -> bool {
    painted.iter().any(|line| line.text.contains(needle))
}

/// The first painted line that is exactly `text`, top to bottom, left to
/// right.
fn find(painted: &[Painted], text: &str) -> Rect {
    painted
        .iter()
        .filter(|line| line.text == text)
        .map(|line| line.rect)
        .min_by(|a, b| {
            (a.top(), a.left())
                .partial_cmp(&(b.top(), b.left()))
                .expect("finite")
        })
        .unwrap_or_else(|| panic!("nothing painted {text:?}"))
}

/// A show on the fake's local device: Kick (mono) on input 1, Keys
/// (stereo), and a stereo Main.
fn local_show() -> Show {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Local",
        SampleRate::Hz48000,
        ClockSource::Local(LOCAL_DEVICE.to_owned()),
    );
    show.apply(&[
        Edit::AddChannel {
            channel: Channel::new(KICK, "Kick", Width::Mono, InsertCount::Four),
            at: 0,
        },
        Edit::AddChannel {
            channel: Channel::new(KEYS, "Keys", Width::Stereo, InsertCount::Four),
            at: 1,
        },
        Edit::AddBus {
            bus: Bus::new(MAIN, BusPreset::Main, Width::Stereo, BusProfile::In32),
            at: 0,
        },
        Edit::PatchInput(InputPatch {
            channel: KICK,
            side: SourceSide::A,
            input: IoChannel(0),
        }),
    ])
    .expect("the show is valid");
    show
}

/// Setup reads the host settings once, lists the MIDI inputs that exist,
/// and a switch sends the new input list as a host settings change. The
/// host's answer shows.
#[test]
fn setup_sends_a_host_change_for_a_changed_setting() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Setup);
    ui.frames(4);
    assert_eq!(fake.host_requests(), [HostRequest::Read], "one read");
    for words in [
        "Audio and I/O",
        "MIDI inputs",
        "X-Touch",
        "Network audio",
        "Scan again",
    ] {
        assert!(contains(&painted, words), "Setup lacks {words:?}");
    }
    let painted = ui.frames(1);
    let row = find(&painted, "X-Touch");
    let switch = painted
        .iter()
        .filter(|line| line.text == "Off" && (line.rect.center().y - row.center().y).abs() < 4.0)
        .map(|line| line.rect.center())
        .next()
        .expect("the X-Touch switch");
    ui.click(switch);
    let painted = ui.frames(2);
    assert_eq!(
        fake.host_requests().last(),
        Some(&HostRequest::Change(vec![HostChange::MidiInputs(vec![
            "X-Touch".to_owned()
        ])]))
    );
    assert_eq!(fake.host_settings().midi_inputs, ["X-Touch"]);
    assert!(contains(&painted, "Saved."));
}

/// A new show rate starts a new session, so the first click only asks and
/// says that audio stops; the second commits `SetRate`.
#[test]
fn a_rate_change_asks_first() {
    let fake = FakeLink::new(local_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Setup);
    let painted = ui.click_text("Use 96 kHz");
    assert_eq!(fake.show().rate, SampleRate::Hz48000, "one click asks");
    assert!(contains(
        &painted,
        "A new rate starts a new session: audio stops for a moment."
    ));
    ui.click_text("Confirm 96 kHz");
    assert_eq!(fake.show().rate, SampleRate::Hz96000);
}

/// Where the device names its channels, the Patch screen shows the name
/// with the number; the matrix patches a cross point with one click.
#[test]
fn the_patch_screen_shows_port_names_and_the_matrix_patches() {
    let fake = FakeLink::new(local_show());
    let names = |kind: &str| (1..=16).map(|n| format!("system:{kind}_{n}")).collect();
    fake.set_port_names(names("capture"), names("playback"));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Patch);
    assert!(
        contains(&painted, "In 1 · system:capture_1"),
        "the input picker names the port"
    );

    let painted = ui.click_text("Matrix");
    assert!(contains(&painted, "Source A") && contains(&painted, "Source B"));
    let column = find(&painted, "3").center().x;
    let row = find(&painted, "Kick").center().y;
    ui.click(Pos2::new(column, row));
    ui.frames(2);
    assert!(
        fake.show().patch.inputs.iter().any(|patch| {
            (patch.channel, patch.side, patch.input) == (KICK, SourceSide::A, IoChannel(2))
        }),
        "a click on Kick and input 3 patches it"
    );
}
