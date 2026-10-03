//! Runs frames of the whole UI on an `egui::Context` without a window,
//! against the fake engine.

mod support;

use egui::{Event, Pos2, RawInput, Rect, Shape, Vec2};
use lambda_model::{
    Change, ChannelParam, FxKind, InputPatch, InsertSlot, IoChannel, MidiAction, MidiChannel,
    MidiMessage, MidiPattern, OutputPatch, OutputSource, ParamGroup, ParamRef, ParamSet,
    ParamValue, SourceSide, StripRef, U7,
};
use lambda_protocol::Request;
use lambda_protocol::{DspTime, EngineMessage, MeterFrame, StripMeters, Telemetry, TunnelCounters};
use lambda_ui::edits::{MIDI_FLOOR_DB, NewBus, NewChannels, create_fx};
use lambda_ui::fake::cost;
use lambda_ui::{
    ConnectError, FakeLink, HostNotice, HostState, LambdaApp, NoticeLevel, Overlay, PairingAction,
    PairingRequest, Screen,
};
use std::time::Duration;
use support::{FakeConnector, FakeNetwork, KEYS, KICK, MAIN, VOX, demo_show};

/// A headless UI: a context, the app, a clock, the modifiers held, the
/// host state and the last pairing action.
struct Harness {
    ctx: egui::Context,
    app: LambdaApp,
    time: f64,
    modifiers: egui::Modifiers,
    host: HostState,
    pairing: Option<PairingAction>,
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
            modifiers: egui::Modifiers::NONE,
            host: HostState::default(),
            pairing: None,
        }
    }

    /// The app as the desktop app makes it: with the Network and Connect
    /// screens.
    fn desktop(fake: &FakeLink) -> Self {
        let mut harness = Self::new(fake);
        let app = std::mem::replace(
            &mut harness.app,
            LambdaApp::new(&harness.ctx, Box::new(fake.clone()), None),
        );
        harness.app = app
            .with_network(Box::new(FakeNetwork::new()))
            .with_connector(Box::new(FakeConnector(fake.clone())));
        harness
    }

    /// Shows `screen` and runs frames until it settles.
    fn open(&mut self, screen: Screen) -> Vec<Painted> {
        self.app.view_mut().screen = screen;
        self.frames(3)
    }

    /// Clicks `text` in the row that `row` names, then runs frames.
    fn click_in_row(&mut self, row: &str, text: &str) -> Vec<Painted> {
        let painted = self.frames(1);
        self.click(in_row(&painted, row, text));
        self.frames(2)
    }

    /// Clicks the first painted `text`, then runs frames.
    fn click_text(&mut self, text: &str) -> Vec<Painted> {
        let painted = self.frames(1);
        self.click(find(&painted, text).center());
        self.frames(2)
    }

    /// Runs one frame with `events`. Returns every text that it painted.
    fn frame(&mut self, events: Vec<Event>) -> Vec<Painted> {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 920.0))),
            time: Some(self.time),
            modifiers: self.modifiers,
            events,
            ..RawInput::default()
        };
        let output = self.ctx.run_ui(input, |ui| {
            if let Some(action) = self.app.frame_with_host(ui, &self.host) {
                self.pairing = Some(action);
            }
        });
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

    /// Clicks at `pos`: move, press, release.
    fn click(&mut self, pos: Pos2) {
        let modifiers = self.modifiers;
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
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

/// The rectangle of the first painted line that is exactly `text`, top to
/// bottom, left to right.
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

/// The centre of the first `text` on the line of the first `row` text.
fn in_row(painted: &[Painted], row: &str, text: &str) -> Pos2 {
    let y = find(painted, row).center().y;
    painted
        .iter()
        .filter(|line| line.text == text && (line.rect.center().y - y).abs() < 4.0)
        .map(|line| line.rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap_or_else(|| panic!("no {text:?} in the row of {row:?}"))
}

/// Every screen and every overlay draws from a live show, with meter
/// frames and telemetry arriving, and no frame panics.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one walk through every screen and overlay"
)]
fn every_screen_and_overlay_draws() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::desktop(&fake);
    for _ in 0..4 {
        fake.send_meters(MeterFrame {
            strips: vec![StripMeters {
                strip: StripRef::Channel(KICK),
                input: vec![-12.0],
                pre_fader: vec![-10.0],
                post_fader: vec![-1.0],
                reduction: vec![lambda_protocol::FxReduction {
                    fx: support::COMP,
                    db: 6.0,
                }],
            }],
        });
        ui.frame(Vec::new());
    }
    let mixer = ui.frames(2);
    for text in [
        "Lambda",
        "Kick",
        "Vox",
        "Keys",
        "Main",
        "Cue",
        "Compressor",
        "Mute",
        "PFL",
    ] {
        assert!(contains(&mixer, text), "the mixer lacks {text:?}");
    }

    let view = ui.app.view_mut();
    view.screen = Screen::Strip;
    view.select(StripRef::Channel(KICK));
    view.insert = Some(1);
    let editor = ui.frames(2);
    for text in [
        "Trim",
        "Sends",
        "Inserts",
        "Threshold",
        "Ratio",
        "Gain reduction",
        "Bypass",
    ] {
        assert!(contains(&editor, text), "the strip editor lacks {text:?}");
    }

    let slot = InsertSlot {
        strip: StripRef::Channel(KICK),
        index: 0,
    };
    let overlays = [
        (Overlay::FxPicker(slot), "Reverb"),
        (Overlay::AddChannels(NewChannels::default()), "Vocal"),
        (Overlay::AddBus(NewBus::default()), "FX return"),
        (Overlay::AddSend(StripRef::Channel(KICK)), "Add send"),
        (
            Overlay::RemoveStrip(StripRef::Channel(KICK)),
            "Remove Kick?",
        ),
        (Overlay::InputPicker(KEYS, SourceSide::B), "In 15–16"),
        (Overlay::OutputPicker(OutputSource::Cue), "Out 1–2"),
    ];
    for (overlay, text) in overlays {
        ui.app.view_mut().overlay = Some((overlay, Pos2::new(400.0, 200.0)));
        let painted = ui.frames(2);
        assert!(contains(&painted, text), "the overlay lacks {text:?}");
    }
    ui.app.view_mut().overlay = None;

    fake.push(EngineMessage::Telemetry(Telemetry {
        block: DspTime {
            mean_ns: 120_000,
            max_ns: 300_000,
        },
        workers: vec![DspTime {
            mean_ns: 110_000,
            max_ns: 290_000,
        }],
        deadline_misses: 2,
        underruns: 0,
        tunnel: Some(TunnelCounters { late: 0, lost: 3 }),
    }));
    let screens: [(Screen, &[&str]); 5] = [
        (
            Screen::Patch,
            &[
                "Tunnel endpoints: 16 inputs, 16 outputs",
                "Source A",
                "Add output",
                "Cue",
            ],
        ),
        (
            Screen::Scenes,
            &[
                "Store",
                "No scenes yet.",
                "Recall safes",
                "Store a scene to edit its scope.",
            ],
        ),
        (
            Screen::Setup,
            &[
                "PC engine",
                "Worker 1",
                "Deadline misses",
                "Tunnel lost",
                "fake-device",
                "MIDI map",
                "UDP port",
                "Learn",
            ],
        ),
        (
            Screen::Network,
            &[
                "Stage box 1–8  to  In 1–8",
                "Clock locked",
                "Stage rack",
                "From Lambda",
            ],
        ),
        (
            Screen::Connect,
            &[
                "This machine",
                "Connected",
                "10.0.0.5:5190",
                "FOH",
                "Forget",
            ],
        ),
    ];
    for (screen, texts) in screens {
        let painted = ui.open(screen);
        assert!(contains(&painted, screen.label()), "no tab for {screen:?}");
        for text in texts {
            assert!(contains(&painted, text), "{screen:?} lacks {text:?}");
        }
    }

    // A failed link shows why, in plain words.
    fake.fail(ConnectError::WrongCode);
    let painted = ui.frames(2);
    assert!(contains(&painted, "Not connected"));
    assert!(contains(&painted, ConnectError::WrongCode.text()));
}

/// Without a network link or a connector, the Network and Connect screens
/// have no tabs.
#[test]
fn optional_screens_hide_without_their_links() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(3);
    assert!(contains(&painted, "Setup"));
    assert!(!contains(&painted, "Network") && !contains(&painted, "Connect"));
}

/// The patch editor patches channel sources and outputs through clicks,
/// each as a transaction that the engine commits; the A/B switch is a
/// parameter set.
#[test]
fn patch_editor_patches_inputs_and_outputs() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Patch);

    ui.click_in_row("Kick", "None");
    ui.click_text("In 3");
    let input = |channel, side, first| InputPatch {
        channel,
        side,
        input: IoChannel(first),
    };
    assert_eq!(
        fake.show().patch.inputs,
        vec![input(KICK, SourceSide::A, 2)]
    );

    // A stereo channel takes pairs; the second picker cell is source B.
    let painted = ui.frames(1);
    let y = find(&painted, "Keys").center().y;
    let b_cell = painted
        .iter()
        .filter(|line| line.text == "None" && (line.rect.center().y - y).abs() < 4.0)
        .map(|line| line.rect.center())
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .expect("Keys shows its unpatched sources");
    ui.click(b_cell);
    let picker = ui.frames(2);
    assert!(contains(&picker, "In 5–6") && !picker.iter().any(|line| line.text == "In 5"));
    ui.click_text("In 5–6");
    assert!(
        fake.show()
            .patch
            .inputs
            .contains(&input(KEYS, SourceSide::B, 4))
    );

    ui.click_in_row("Kick", "B");
    assert_eq!(fake.show().channels[0].source, SourceSide::B);

    ui.click_in_row("Main", "Add output");
    ui.click_text("Out 1–2");
    let main = OutputPatch {
        source: OutputSource::Bus(MAIN),
        output: IoChannel(0),
    };
    assert_eq!(fake.show().patch.outputs, vec![main]);
    // The cue bus takes the same pair: it replaces Main there.
    ui.click_in_row("Cue", "Add output");
    let picker = ui.frames(1);
    assert!(contains(&picker, "replaces Main"));
    ui.click_text("Out 1–2");
    assert_eq!(
        fake.show().patch.outputs,
        vec![OutputPatch {
            source: OutputSource::Cue,
            output: IoChannel(0),
        }]
    );
    ui.click_text("Out 1–2  ×");
    assert!(fake.show().patch.outputs.is_empty());
}

/// The scene editor stores a scene, edits its scope and ramp, sets a
/// recall safe, and recalls: the engine restores the stored values in the
/// scope and leaves the safe ones.
#[test]
#[allow(clippy::float_cmp, reason = "a recall sets the exact stored value")]
fn scene_editor_stores_scopes_and_recalls() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Scenes);
    ui.click_text("Store");
    let scenes = fake.show().scenes;
    assert_eq!(scenes.len(), 1);
    assert_eq!((scenes[0].number, scenes[0].name.as_str()), (1, "Scene 1"));
    assert!(!scenes[0].values.is_empty(), "the scene captured the mix");

    // Pan leaves every strip, then comes back for Kick alone.
    let painted = ui.frames(1);
    let pan = find(&painted, "Pan");
    let cell = |painted: &[Painted], row: &str| {
        Pos2::new(pan.left() + 32.0, find(painted, row).center().y)
    };
    ui.click(cell(&painted, "Every strip"));
    let painted = ui.frames(2);
    ui.click(cell(&painted, "Kick  mono"));
    ui.frames(2);
    let scope = fake.show().scenes[0].scope.clone();
    assert!(scope.contains(StripRef::Channel(KICK), ParamGroup::Pan));
    assert!(!scope.contains(StripRef::Channel(VOX), ParamGroup::Pan));
    assert!(scope.contains(StripRef::Channel(VOX), ParamGroup::FaderMute));

    ui.click_text("2.0 s");
    assert_eq!(fake.show().scenes[0].ramp.ms(), 2_000);

    // Vox's fader becomes a recall safe.
    ui.click_text("Recall safes");
    let painted = ui.frames(1);
    let fader = find(&painted, "Fader");
    ui.click(Pos2::new(
        fader.left() + 32.0,
        find(&painted, "Vox  mono").center().y,
    ));
    ui.frames(2);
    assert!(
        fake.show()
            .safes
            .contains(StripRef::Channel(VOX), ParamGroup::FaderMute)
    );

    let stored = fake.show().channels[0].fader_db;
    let fader_set = |channel, db| ParamSet {
        target: ParamRef::Channel(channel, ChannelParam::Fader),
        value: ParamValue::Number(db),
        ramp: None,
    };
    fake.commit(Change::Sets(vec![
        fader_set(KICK, -20.0),
        fader_set(VOX, -20.0),
    ]));
    ui.click_text("Recall");
    let show = fake.show();
    assert_eq!(show.channels[0].fader_db, stored, "Kick is recalled");
    assert_eq!(show.channels[1].fader_db, -20.0, "Vox's fader is safe");
}

/// MIDI learn binds the next MIDI message that the engine receives to the
/// chosen control, as one transaction.
#[test]
fn midi_learn_binds_the_next_message() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Setup);
    ui.click_text("Fader");
    ui.click_text("Learn");
    let pattern = MidiPattern {
        channel: MidiChannel::new(0).expect("channel 1"),
        message: MidiMessage::ControlChange(U7::new(7).expect("CC 7")),
    };
    fake.send_midi(pattern);
    let painted = ui.frames(3);
    let map = fake.show().midi;
    assert_eq!(map.0.len(), 1);
    assert_eq!(map.0[0].pattern, pattern);
    assert_eq!(
        map.0[0].action,
        MidiAction::SetParam {
            target: ParamRef::Channel(KICK, ChannelParam::Fader),
            min: MIDI_FLOOR_DB,
            max: 10.0,
        }
    );
    assert!(contains(&painted, "Ch 1  CC 7") && contains(&painted, "Kick fader"));
}

/// A click on a strip's Mute goes to the engine as a parameter set, and
/// the committed delta comes back into the mirror and the show.
#[test]
fn a_click_on_mute_reaches_the_engine() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    let mute = painted
        .iter()
        .find(|line| line.text == "Mute")
        .map(|line| line.rect.center())
        .expect("the first strip shows Mute");
    ui.click(mute);
    ui.frames(2);
    assert!(fake.show().channels[0].mute, "the engine has Kick muted");
    let mirror = ui.app.session().mirror();
    assert!(mirror.show().is_some_and(|show| show.channels[0].mute));
}

/// A rejected transaction shows its reasons on the fault line and marks
/// the strip that it names.
#[test]
fn a_rejected_transaction_shows_its_reasons() {
    let fake = FakeLink::new(demo_show());
    fake.set_budget(Some(cost(&fake.show())));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let slot = InsertSlot {
        strip: StripRef::Channel(KEYS),
        index: 0,
    };
    let edit = create_fx(&fake.show(), slot, FxKind::Gate).expect("Keys exists");
    ui.app
        .session_mut()
        .transact(vec![edit])
        .expect("the link is open");
    let painted = ui.frames(2);
    assert!(contains(&painted, "Not admitted"));
    assert!(contains(
        &painted,
        "DSP budget: needs 0.45 ms per block, the budget is 0.40 ms"
    ));
    assert!(contains(&painted, "Gate on Keys"));
    assert!(contains(&painted, "REJ"));
}

/// A point on Kick's fader travel, the leftmost one, above its lowest
/// mark.
fn kick_fader(painted: &[Painted]) -> Pos2 {
    let bottom = painted
        .iter()
        .filter(|line| line.text == "60")
        .map(|line| line.rect)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the mixer draws fader marks");
    Pos2::new(bottom.right() + 12.0, bottom.center().y - 20.0)
}

/// A fader resets to 0 dB only on Ctrl-click (Cmd-click on macOS). A
/// double-click, which an operator can make by accident, does nothing.
#[test]
#[allow(clippy::float_cmp, reason = "-30 and 0 dB are exact in f32")]
fn only_a_modifier_click_resets_a_fader() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app
        .session_mut()
        .request(Request::Set(vec![ParamSet {
            target: ParamRef::Channel(KICK, ChannelParam::Fader),
            value: ParamValue::Number(-30.0),
            ramp: None,
        }]))
        .expect("the link is open");
    let painted = ui.frames(2);
    let pos = kick_fader(&painted);
    ui.click(pos);
    ui.click(pos);
    ui.frames(2);
    assert_eq!(
        fake.show().channels[0].fader_db,
        -30.0,
        "a double-click resets"
    );
    ui.modifiers = egui::Modifiers::COMMAND;
    ui.click(pos);
    ui.frames(2);
    assert_eq!(fake.show().channels[0].fader_db, 0.0);
}

/// Host notices draw as fault lines, and a pairing request shows its code
/// alone on a line and gives back the operator's choice.
#[test]
fn host_notices_and_pairing_draw_through_the_app() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.host = HostState {
        notices: vec![HostNotice {
            level: NoticeLevel::Warn,
            title: "MIDI input",
            message: "No MIDI device is open.".to_owned(),
        }],
        pairing: Some(PairingRequest {
            name: "Laptop".to_owned(),
            code: "123456".to_owned(),
            expires_in: Duration::from_secs(252),
        }),
    };
    let painted = ui.frames(4);
    for text in [
        "MIDI input",
        "No MIDI device is open.",
        "Pair Laptop?",
        "Expires in 4:12",
    ] {
        assert!(contains(&painted, text), "the app lacks {text:?}");
    }
    find(&painted, "123456");
    ui.click_text("Reset pairing");
    assert_eq!(ui.pairing, Some(PairingAction::Reset));
}
