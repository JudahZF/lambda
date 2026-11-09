//! Runs frames of the whole UI on an `egui::Context` without a window,
//! against the fake engine.

mod support;

use std::num::NonZeroU8;

use egui::{Event, Pos2, RawInput, Rect, Shape, Vec2};
use lambda_model::{
    Aes67Receive, Aes67Send, BusPreset, Change, Channel, ChannelId, ChannelParam, ClockSource,
    CueSource, DirectTap, Edit, FxKind, InputPatch, InsertCount, InsertSlot, IoChannel, Layer,
    LayerId, MidiAction, MidiChannel, MidiMessage, MidiPattern, ObjectRef, OutputPatch,
    OutputSource, PacketTime, ParamGroup, ParamRef, ParamSet, ParamValue, PtpDomain, SendParam,
    Show, SourceSide, StreamId, StripRef, U7, Width,
};
use lambda_protocol::{
    Aes67Telemetry, ClockReport, DspTime, EngineMessage, HostFault, HostReport, InputReport, Limit,
    MeterFrame, NotReady, ProtectSide, PtpState, Reason, RedundancyReport, RedundancyState,
    Request, StreamCounters, StripMeters, Telemetry, TunnelCounters,
};
use lambda_ui::edits::{MIDI_FLOOR_DB, NewBus, NewChannels, create_fx};
use lambda_ui::fake::cost;
use lambda_ui::{
    ConnectError, FakeLink, HostAction, HostNotice, HostState, LambdaApp, LinkState, NoticeAction,
    NoticeLevel, Overlay, PairingAction, PairingRequest, Screen,
};
use std::time::Duration;
use support::{FakeConnector, FakeNetwork, KEYS, KICK, MAIN, VOX, demo_show};
use uuid::Uuid;

/// A headless UI: a context, the app, a clock, the modifiers held, the
/// host state and the last action that the app asked of the host.
struct Harness {
    ctx: egui::Context,
    app: LambdaApp,
    time: f64,
    modifiers: egui::Modifiers,
    host: HostState,
    action: Option<HostAction>,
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
            action: None,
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
                self.action = Some(action);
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
            ..MeterFrame::default()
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
        assert!(contains(&editor, text), "the strip page lacks {text:?}");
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
        (Overlay::OutputPicker(OutputSource::Cue, None), "Out 1–2"),
        (Overlay::AddDirect(DirectTap::PreInsert), "Pre-insert"),
        (Overlay::CueSource, "Silent"),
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
        aes67: None,
    }));
    let screens: [(Screen, &[&str]); 5] = [
        (
            Screen::Patch,
            &[
                "Tunnel endpoints: 16 inputs, 16 outputs",
                "Source A",
                "Add output",
                "Cue",
                "Direct outputs",
                "Add direct output",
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

    // A failed link shows why, in plain words, also on a banner.
    fake.fail(ConnectError::WrongCode);
    let painted = ui.frames(2);
    assert!(contains(&painted, "Not connected"));
    assert!(contains(&painted, ConnectError::WrongCode.text()));
    assert!(contains(&painted, "Link lost"));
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
    ui.click(in_row(&picker, "replaces Main", "Out 1–2"));
    ui.frames(2);
    assert_eq!(
        fake.show().patch.outputs,
        vec![OutputPatch {
            source: OutputSource::Cue,
            output: IoChannel(0),
        }]
    );
    // One click on a patched output opens its picker and changes nothing:
    // a misclick must not take a feed off its output.
    let patched = fake.show().patch.outputs;
    let painted = ui.frames(1);
    ui.click(in_row(&painted, "Cue", "Out 1–2"));
    assert_eq!(fake.show().patch.outputs, patched);
    let picker = ui.frames(1);
    ui.click(in_row(&picker, "remove this output", "None"));
    ui.frames(2);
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

    // Update replaces the stored values, so it needs a second click.
    let stored = fake.show().scenes[0].values.clone();
    fake.commit(Change::Sets(vec![ParamSet {
        target: ParamRef::Channel(KICK, ChannelParam::Fader),
        value: ParamValue::Number(-12.0),
        ramp: None,
    }]));
    ui.click_text("Update");
    assert_eq!(fake.show().scenes[0].values, stored, "one click updates");
    ui.click_text("Confirm update");
    assert_ne!(fake.show().scenes[0].values, stored);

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

/// MIDI learn binds the first MIDI message that the engine reports after
/// Learn is armed, not one that came before, as one transaction.
#[test]
fn midi_learn_binds_the_next_message() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Setup);
    let pattern = |cc| MidiPattern {
        channel: MidiChannel::new(0).expect("channel 1"),
        message: MidiMessage::ControlChange(U7::new(cc).expect("a CC number")),
    };
    fake.send_midi(pattern(1));
    ui.frames(2);
    ui.click_text("Fader");
    ui.click_text("Learn");
    fake.send_midi(pattern(7));
    fake.send_midi(pattern(8));
    let painted = ui.frames(3);
    let map = fake.show().midi;
    assert_eq!(map.0.len(), 1);
    assert_eq!(map.0[0].pattern, pattern(7));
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

/// The host report of the engine shows as notices. A fault offers a
/// restart only where this process hosts the engine; a remote UI says
/// where to restart it. Until a local link has a report, the desktop shows
/// its host's state itself: a hello waits while the engine is down. A
/// show that does not run names its objects. A failed MIDI input does not
/// stop Learn: other inputs can still run.
#[test]
fn the_host_report_shows_as_notices() {
    let fake = FakeLink::new(demo_show());
    fake.set_local(true);
    let mut ui = Harness::new(&fake);
    assert!(!ui.app.shows_local_report());
    ui.frames(4);
    fake.send_host(HostReport {
        clock: ClockReport::Running,
        fault: Some(HostFault::DspHalted),
        unadmitted: vec![Reason {
            limit: Limit::DspBudget,
            needed: 450_000,
            available: 400_000,
            objects: vec![ObjectRef::Channel(VOX)],
        }],
        midi: InputReport::Failed("no input named \"X-Touch\"".to_owned()),
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: None,
    });
    let painted = ui.frames(2);
    assert!(ui.app.shows_local_report());
    assert!(contains(&painted, "stays down until a restart"));
    assert!(contains(&painted, "audio is silent. DSP budget"));
    assert!(contains(&painted, "Change Vox"), "the notice names Vox");
    assert!(contains(&painted, "no input named \"X-Touch\""));
    ui.click_text("Restart engine");
    assert_eq!(
        ui.action,
        Some(HostAction::Notice(NoticeAction::RestartEngine))
    );

    let setup = ui.open(Screen::Setup);
    assert!(contains(&setup, "Learn hears only the inputs that run"));
    assert!(contains(&setup, "Learn binds the next MIDI message"));

    fake.set_local(false);
    let painted = ui.frames(2);
    assert!(!ui.app.shows_local_report());
    assert!(!contains(&painted, "Restart engine"));
    assert!(contains(&painted, "restarted on its machine"));
}

/// A start fault gives the host's error, which already says what did not
/// start, once.
#[test]
fn a_start_fault_says_once_what_did_not_start() {
    let report = HostReport {
        clock: ClockReport::Running,
        fault: Some(HostFault::Start(
            "the engine did not start: the show is not valid".to_owned(),
        )),
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: None,
    };
    let notices = lambda_ui::screens::notice::report_notices(&report, 0.0, None, true);
    assert_eq!(
        notices[0].message,
        "The engine did not start: the show is not valid. The host tries again."
    );
}

fn redundancy(
    state: RedundancyState,
    side: ProtectSide,
    not_ready: Vec<NotReady>,
    peer: Option<Vec<NotReady>>,
) -> HostReport {
    HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: Some(RedundancyReport {
            group: std::num::NonZeroU16::MIN,
            state,
            not_ready,
            side,
            peer,
        }),
    }
}

/// An engine that follows says so and why, so that an operator knows that
/// edits go to the engine in control. A main in control with a ready
/// backup has no notice; one with a backup that is not ready says why.
#[test]
fn redundancy_notices_say_who_is_in_control() {
    let notices = |report| lambda_ui::screens::notice::report_notices(&report, 0.0, None, false);
    let ready = Some(Vec::new());
    assert!(
        notices(redundancy(
            RedundancyState::InControl,
            ProtectSide::Main,
            Vec::new(),
            ready
        ))
        .is_empty()
    );
    let following = notices(redundancy(
        RedundancyState::Following,
        ProtectSide::Backup,
        vec![
            NotReady::Syncing,
            NotReady::Latency {
                control: 160,
                own: 172,
            },
        ],
        None,
    ));
    assert_eq!(
        following[0].message,
        "Following the engine in control, not ready: it waits for the show of the engine in \
         control; its latency is 172 samples, the other engine's 160. It accepts no edits; \
         edit the engine in control."
    );
    let unprotected = notices(redundancy(
        RedundancyState::InControl,
        ProtectSide::Main,
        Vec::new(),
        Some(vec![NotReady::Inputs]),
    ));
    assert_eq!(
        unprotected[0].message,
        "The backup engine is not ready: its inputs are not valid."
    );
    assert_eq!(unprotected[0].action, None);
}

/// Decision of 5 November 2026: on a backup in control, the operator
/// returns control to the main from the notice, only once the main is
/// ready. The action goes to the engine as `HandOver`.
#[test]
fn a_backup_in_control_offers_the_return_once_the_main_is_ready() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    fake.send_host(redundancy(
        RedundancyState::InControl,
        ProtectSide::Backup,
        Vec::new(),
        Some(vec![NotReady::Syncing]),
    ));
    let painted = ui.frames(2);
    assert!(contains(&painted, "The main is not ready"));
    assert!(!contains(&painted, "Return to main"));

    fake.send_host(redundancy(
        RedundancyState::InControl,
        ProtectSide::Backup,
        Vec::new(),
        Some(Vec::new()),
    ));
    ui.frames(2);
    ui.click_text("Return to main");
    ui.frames(2);
    assert_eq!(fake.hand_overs(), 1);
    assert_eq!(
        ui.action, None,
        "the engine handles it, not the host program"
    );
}

/// A direct output is patched from a tap and a channel, moves to another
/// tap on the same outputs, and is unpatched, each as one transaction.
#[test]
fn direct_outputs_patch_change_tap_and_unpatch() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Patch);
    ui.click_text("Add direct output");
    ui.click_text("Pre-fader");
    let painted = ui.frames(1);
    // The form opens under its action, so its title is the lower one.
    let title = painted
        .iter()
        .filter(|line| line.text == "Add direct output")
        .map(|line| line.rect.bottom())
        .fold(f32::MIN, f32::max);
    // The first Vox under the title: the name bar also shows Vox, lower.
    let vox = painted
        .iter()
        .filter(|line| line.text == "Vox" && line.rect.top() > title)
        .min_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .map(|line| line.rect.center())
        .expect("the form lists Vox");
    ui.click(vox);
    // The output picker sizes itself for a frame before it shows.
    let picker = ui.frames(2);
    assert!(
        contains(&picker, "Vox direct, pre-fader to output"),
        "the picker names the tap"
    );
    ui.click_text("Out 3");
    let direct = |tap| OutputPatch {
        source: OutputSource::Direct { channel: VOX, tap },
        output: IoChannel(2),
    };
    assert_eq!(fake.show().patch.outputs, vec![direct(DirectTap::PreFader)]);

    ui.click_text("Post-fader");
    assert_eq!(
        fake.show().patch.outputs,
        vec![direct(DirectTap::PostFader)]
    );

    ui.click_text("Out 3");
    let picker = ui.frames(1);
    ui.click(in_row(&picker, "remove this output", "None"));
    ui.frames(2);
    assert!(fake.show().patch.outputs.is_empty());

    // The next direct output starts from the tap picked last.
    ui.click_text("Add direct output");
    assert!(matches!(
        ui.app.view_mut().overlay,
        Some((Overlay::AddDirect(DirectTap::PreFader), _))
    ));
}

/// An FX kind that the engine does not run stays in its insert as a
/// placeholder: marked as not running, its settings read-only. The FX
/// picker does not offer the kind.
#[test]
fn a_placeholder_fx_shows_as_not_running() {
    let fake = FakeLink::new(demo_show());
    let runs: Vec<FxKind> = FxKind::ALL
        .into_iter()
        .filter(|kind| *kind != FxKind::Compressor)
        .collect();
    fake.set_fx(&runs);
    let mut ui = Harness::new(&fake);
    let mixer = ui.frames(4);
    // A mixer slot is too narrow for the words: they show on hover.
    ui.frame(vec![Event::PointerMoved(
        find(&mixer, "Compressor").center(),
    )]);
    let hovered = ui.frames(60);
    assert!(
        contains(&hovered, "This engine does not run Compressor"),
        "Kick's Compressor is a placeholder"
    );

    let view = ui.app.view_mut();
    view.select(StripRef::Channel(KICK));
    view.insert = Some(1);
    let editor = ui.open(Screen::Strip);
    assert!(contains(&editor, "Not running"));
    assert!(contains(&editor, "This engine does not run Compressor"));
    ui.click_text("Bypass");
    assert!(
        !fake
            .show()
            .fx(support::COMP)
            .expect("Kick's Compressor")
            .bypass,
        "a placeholder's settings are read-only"
    );

    let slot = InsertSlot {
        strip: StripRef::Channel(KICK),
        index: 0,
    };
    ui.app.view_mut().screen = Screen::Setup;
    ui.app.view_mut().overlay = Some((Overlay::FxPicker(slot), Pos2::new(400.0, 200.0)));
    let picker = ui.frames(2);
    assert!(contains(&picker, "Gate") && !contains(&picker, "Compressor"));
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

/// A main bus on a layer shows twice, in its column and in the main
/// section. Each copy has its own controls: a click on the layer copy's
/// Mute mutes the bus once.
#[test]
fn a_main_bus_on_a_layer_has_its_own_controls() {
    let mut show = demo_show();
    show.layers.layers = vec![Layer {
        id: LayerId(Uuid::from_u128(0xA)),
        columns: vec![Some(StripRef::Bus(MAIN))],
    }];
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    let mute = painted
        .iter()
        .filter(|line| line.text == "Mute")
        .min_by(|a, b| a.rect.left().total_cmp(&b.rect.left()))
        .map(|line| line.rect.center())
        .expect("the layer column shows Mute");
    ui.click(mute);
    ui.frames(2);
    assert!(fake.show().buses[0].mute, "the engine has Main muted");
}

/// A rejected transaction shows its reasons on the banner and marks the
/// strip that it names.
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
    assert!(contains(&painted, "Rejected"));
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

/// A fader or a send level resets to 0 dB only on Ctrl-click (Cmd-click
/// on macOS). A click or a double-click, which an operator can make by
/// accident, does nothing: a send level must not jump to the click.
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

    // Kick's send to Main, in the strip page: the first Level track.
    let level = ParamRef::Send {
        from: StripRef::Channel(KICK),
        to: MAIN,
        param: SendParam::Level,
    };
    ui.app
        .session_mut()
        .request(Request::Set(vec![ParamSet {
            target: level,
            value: ParamValue::Number(-30.0),
            ramp: None,
        }]))
        .expect("the link is open");
    ui.modifiers = egui::Modifiers::NONE;
    ui.app.view_mut().select(StripRef::Channel(KICK));
    let painted = ui.open(Screen::Strip);
    let label = find(&painted, "Level");
    // Near the right end of the track, under the label row.
    let track = Pos2::new(label.left() + 270.0, label.center().y + 14.0);
    let send_level = || fake.show().channels[0].sends[0].level_db;
    ui.click(track);
    ui.click(track);
    ui.frames(2);
    assert_eq!(send_level(), -30.0, "a click moves a send level");
    ui.modifiers = egui::Modifiers::COMMAND;
    ui.click(track);
    ui.frames(2);
    assert_eq!(send_level(), 0.0);
}

/// Removing an FX instance or a send, and switching the clock source,
/// cannot be undone, so one click does not do it. Esc disarms a removal.
#[test]
fn changes_that_cannot_be_undone_need_a_second_click() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(StripRef::Channel(KICK));
    view.insert = Some(1);
    ui.open(Screen::Strip);

    // Kick's Compressor, the only "Remove" in the FX column.
    let painted = ui.click_in_row("Bypass", "Remove");
    assert_eq!(fake.show().fx.len(), 2, "one click removes the FX");
    assert!(contains(&painted, "Confirm remove"));
    ui.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    let painted = ui.frames(1);
    assert!(!contains(&painted, "Confirm remove"), "Esc disarms");
    ui.click_in_row("Bypass", "Remove");
    ui.click_text("Confirm remove");
    assert!(fake.show().fx(support::COMP).is_err());

    // Kick's send to Main: the first send row.
    ui.click_in_row("Pre fader", "Remove");
    assert_eq!(fake.show().channels[0].sends.len(), 2, "one click removes");
    ui.click_text("Confirm");
    assert_eq!(fake.show().channels[0].sends.len(), 1);

    ui.open(Screen::Setup);
    ui.click_text("fake-device");
    assert_eq!(fake.show().clock, ClockSource::Tunnel, "one click switches");
    let painted = ui.frames(1);
    assert!(contains(&painted, "Audio stops while the engine restarts"));
    ui.click_text("Switch");
    assert_eq!(
        fake.show().clock,
        ClockSource::Local("fake-device".to_owned())
    );
}

/// The cue column sets the source of the cue bus when no strip is soloed.
#[test]
fn the_cue_column_sets_the_idle_source() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.click_text("Silent");
    let painted = ui.frames(1);
    let title = find(&painted, "Cue source");
    let main = painted
        .iter()
        .filter(|line| line.text == "Main" && line.rect.top() > title.bottom())
        .map(|line| line.rect.center())
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .expect("the picker lists Main");
    ui.click(main);
    ui.frames(2);
    assert_eq!(fake.show().cue.idle, CueSource::Bus(MAIN));
}

/// The Setup screen saves the running show to the engine's library and
/// loads a stored show after a confirmation. Delete and New show also need
/// a confirmation.
#[test]
fn the_show_library_saves_and_loads() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Setup);
    assert!(contains(&painted, "No stored shows."));
    ui.click_in_row("Rename", "Save");
    let painted = ui.frames(2);
    assert!(
        contains(&painted, "running"),
        "the list shows the saved show"
    );

    fake.commit(Change::Edits(vec![Edit::RenameShow("Late".to_owned())]));
    ui.click_in_row("running", "Demo");
    ui.click_text("Load");
    assert_eq!(fake.show().name, "Late", "one click loads");
    ui.click_text("Confirm load");
    assert_eq!(fake.show().name, "Demo");

    // Delete, as Load, needs a second click; the running show stays.
    ui.click_in_row("running", "Demo");
    ui.click_text("Delete");
    ui.click_text("Confirm delete");
    let painted = ui.frames(2);
    assert!(contains(&painted, "No stored shows."));
    assert_eq!(fake.show().name, "Demo");

    // New show replaces the running show only after the confirmation.
    ui.click_text("New show…");
    ui.click_text("Monitors");
    ui.click_text("Create");
    assert_eq!(fake.show().name, "Demo", "one click makes no show");
    ui.click_text("Confirm new show");
    let show = fake.show();
    assert_eq!(show.name, "New show");
    assert!(show.buses.iter().all(|bus| bus.preset == BusPreset::Aux));
}

/// Host notices draw as banners, and a pairing request shows its code
/// alone on a line and gives back the operator's choice, also on Esc.
#[test]
fn host_notices_and_pairing_draw_through_the_app() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.host = HostState {
        notices: vec![
            HostNotice {
                level: NoticeLevel::Warn,
                title: "MIDI input",
                message: "No MIDI device is open.".to_owned(),
                action: None,
            },
            HostNotice {
                level: NoticeLevel::Fault,
                title: "Local engine",
                message: "The engine stopped after repeated DSP faults.".to_owned(),
                action: Some(NoticeAction::RestartEngine),
            },
        ],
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
    assert_eq!(ui.action, Some(HostAction::Pairing(PairingAction::Reset)));
    ui.action = None;
    ui.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert_eq!(
        ui.action,
        Some(HostAction::Pairing(PairingAction::Dismiss)),
        "Esc dismisses"
    );

    // Without the modal, a notice's action goes back to the host.
    ui.host.pairing = None;
    ui.click_text("Restart engine");
    assert_eq!(
        ui.action,
        Some(HostAction::Notice(NoticeAction::RestartEngine))
    );
}

/// A closed link shows a banner with a shortcut to the Connect screen.
#[test]
fn a_lost_link_offers_connect() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::desktop(&fake);
    ui.frames(4);
    fake.set_state(LinkState::Disconnected);
    ui.click_in_row("Link lost", "Connect");
    assert_eq!(ui.app.view_mut().screen, Screen::Connect);
}

/// Telemetry with AES67 values: the PTP offset and receive counters.
fn aes67_telemetry(offset_ns: Option<i64>, receives: Vec<StreamCounters>) -> EngineMessage {
    EngineMessage::Telemetry(Telemetry {
        block: DspTime {
            mean_ns: 100_000,
            max_ns: 200_000,
        },
        workers: Vec::new(),
        deadline_misses: 0,
        underruns: 0,
        tunnel: None,
        aes67: Some(Aes67Telemetry {
            offset_ns,
            receives,
        }),
    })
}

/// The demo show on the AES67 clock, PTP domain 0.
fn aes67_show() -> Show {
    let mut show = demo_show();
    show.clock = ClockSource::Aes67 {
        domain: PtpDomain::default(),
    };
    show
}

/// AES67 is a clock choice only on an engine that runs it, and the switch
/// needs a confirmation. With the AES67 clock, Setup shows the PTP state,
/// the grandmaster and the offset; a lost lock or grandmaster is also a
/// notice, so the operator sees it on every screen.
#[test]
fn setup_offers_the_aes67_clock_and_shows_ptp() {
    let fake = FakeLink::new(demo_show());
    fake.set_aes67(false);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Setup);
    assert!(
        !contains(&painted, "AES67"),
        "the engine does not run AES67"
    );

    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Setup);
    let painted = ui.click_in_row("PTP domain 0", "AES67");
    assert_eq!(fake.show().clock, ClockSource::Tunnel, "one click switches");
    assert!(contains(
        &painted,
        "Switch the clock to AES67, PTP domain 0?"
    ));
    ui.click_text("Switch");
    assert_eq!(
        fake.show().clock,
        ClockSource::Aes67 {
            domain: PtpDomain::default()
        }
    );
    fake.push(aes67_telemetry(Some(-1_250), Vec::new()));
    let painted = ui.frames(2);
    for text in ["Following", "39a794.fffe.07cbd0", "-1250 ns"] {
        assert!(contains(&painted, text), "Setup lacks {text:?}");
    }
    assert!(!contains(&painted, "No PTP lock"), "a lock is no notice");

    fake.set_ptp(PtpState::Holdover);
    let painted = ui.frames(2);
    assert!(contains(&painted, "Holdover"));
    assert!(contains(&painted, "The grandmaster is gone"));
    fake.set_ptp(PtpState::Unlocked);
    let painted = ui.frames(2);
    assert!(contains(&painted, "Unlocked") && contains(&painted, "None"));
    assert!(contains(&painted, "No PTP lock yet"));
}

/// The Patch screen lists the streams that SAP finds. The operator
/// subscribes one to a first input as one transaction; a stream at
/// another rate or encoding says why it cannot be subscribed. Each
/// receive shows its state, the host's reason when it failed, and its
/// packet counters. An input range that overlaps another receive is not
/// offered. Removal needs a second click.
#[test]
fn the_patch_screen_subscribes_found_streams() {
    let fake = FakeLink::new(aes67_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Patch);
    for text in [
        "AES67 streams: 128 inputs, 128 outputs",
        "PTP: Following, grandmaster 39a794.fffe.07cbd0",
        "No receives. Subscribe to a found stream.",
        "8 ch, L24, 48 kHz, 1 ms",
        "Not the show rate",
        "Not L16 or L24",
    ] {
        assert!(contains(&painted, text), "Patch lacks {text:?}");
    }

    ui.click_in_row("Stage box", "Subscribe");
    let picker = ui.frames(1);
    assert!(contains(&picker, "Stage box to inputs") && contains(&picker, "8 channels"));
    ui.click_text("In 9–16");
    let receives = fake.show().aes67.receives;
    assert_eq!(
        receives,
        vec![Aes67Receive {
            id: receives[0].id,
            session: "Stage box".to_owned(),
            input: IoChannel(8),
        }]
    );
    let stage = receives[0].id;

    let receive = |n, session: &str, input| {
        Edit::PutReceive(Aes67Receive {
            id: StreamId(Uuid::from_u128(n)),
            session: session.to_owned(),
            input: IoChannel(input),
        })
    };
    fake.commit(Change::Edits(vec![
        receive(0x51, "Recorder", 0),
        receive(0x52, "Gone", 19),
    ]));
    fake.push(aes67_telemetry(
        Some(40),
        vec![StreamCounters {
            stream: stage,
            received: 120_000,
            lost: 2,
            late: 1,
        }],
    ));
    let painted = ui.frames(2);
    for text in [
        "In 9–16",
        "Running",
        "120000 received, 2 lost, 1 late",
        "Subscribed",
        "Failed",
        "The engine does not run it: the stream runs at 96000 Hz.",
        "Waiting",
    ] {
        assert!(contains(&painted, text), "Patch lacks {text:?}");
    }

    // Stage box at In 1–8 would cover Recorder's inputs.
    let picker = ui.click_in_row("Stage box", "In 9–16");
    assert!(contains(&picker, "overlaps Recorder"));
    ui.click(in_row(&picker, "overlaps Recorder", "In 1–8"));
    ui.frames(2);
    assert_eq!(fake.show().aes67.receives[0].input, IoChannel(8));
    ui.app.view_mut().overlay = None;

    ui.click_in_row("Stage box", "Remove");
    assert_eq!(fake.show().aes67.receives.len(), 3, "one click removes");
    ui.click_text("Confirm remove");
    let sessions: Vec<String> = fake
        .show()
        .aes67
        .receives
        .into_iter()
        .map(|receive| receive.session)
        .collect();
    assert_eq!(sessions, ["Recorder", "Gone"]);
}

/// The send form adds a send within the channel limit of its packet time,
/// edits it in place by its ID, and the send shows with its outputs and
/// state. Removal needs a second click.
#[test]
fn the_patch_screen_adds_edits_and_removes_sends() {
    let fake = FakeLink::new(aes67_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Patch);
    let form = ui.click_text("Add send");
    assert!(contains(&form, "L24, 48 kHz") && contains(&form, "at most 10"));
    let form = ui.click_text("125 µs");
    assert!(contains(&form, "at most 64"));
    ui.click_text("+");
    ui.click_text("Add");
    let sends = fake.show().aes67.sends;
    let mut send = Aes67Send {
        id: sends[0].id,
        session: "Lambda 1".to_owned(),
        channels: NonZeroU8::new(3).expect("3 channels"),
        output: IoChannel(0),
        packet_time: PacketTime::Us125,
        group: None,
    };
    assert_eq!(sends, vec![send.clone()]);
    let painted = ui.frames(2);
    for text in ["Out 1–3", "125 µs", "Group by engine", "Running"] {
        assert!(contains(&painted, text), "Patch lacks {text:?}");
    }

    ui.click_in_row("Lambda 1", "Edit");
    ui.click_text("1 ms");
    ui.click_text("Apply");
    send.packet_time = PacketTime::Ms1;
    assert_eq!(fake.show().aes67.sends, vec![send]);

    ui.click_in_row("Lambda 1", "Remove");
    assert_eq!(fake.show().aes67.sends.len(), 1, "one click removes");
    ui.click_text("Confirm remove");
    assert!(fake.show().aes67.sends.is_empty());
}

/// The FX picker offers plug-ins when the engine runs them. The browser
/// lists the engine's catalogue, and a click creates the plug-in at the
/// strip's width.
#[test]
fn the_plugin_browser_lists_the_catalogue_and_creates_a_plugin() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let slot = InsertSlot {
        strip: StripRef::Channel(KEYS),
        index: 2,
    };
    ui.app.view_mut().overlay = Some((Overlay::FxPicker(slot), Pos2::new(400.0, 200.0)));
    assert!(contains(&ui.frames(2), "Plug-in…"));
    ui.click_text("Plug-in…");
    // The catalogue comes back from the engine.
    let browser = ui.frames(3);
    assert!(contains(&browser, "Glue Compressor"));
    assert!(contains(&browser, "Old Windows Audio 1.0.4 · Windows"));
    ui.click_text("Hall Reverb");
    ui.frames(2);
    let show = fake.show();
    let id = show.channels[2].inserts[2].expect("a new plug-in in insert 3");
    let fx = show.fx(id).unwrap();
    assert_eq!(fx.width, lambda_model::Width::Stereo);
    let data = fx.plugin.as_deref().unwrap();
    assert_eq!(data.plugin, lambda_ui::fake::fake_plugins()[1].0);

    // An engine that does not run plug-ins does not offer them.
    let placeholders = FakeLink::new(demo_show());
    placeholders.set_fx(&FxKind::KERNELS);
    let mut ui = Harness::new(&placeholders);
    ui.frames(4);
    ui.app.view_mut().overlay = Some((Overlay::FxPicker(slot), Pos2::new(400.0, 200.0)));
    assert!(!contains(&ui.frames(2), "Plug-in…"));
}

/// A plug-in insert shows the generic parameter page: the plug-in, its
/// reserve and one slider per parameter that the engine lists, at the
/// show's normalized value or the default. A slider sets the value.
#[test]
fn the_plugin_page_shows_the_parameters_and_sets_values() {
    let mut show = demo_show();
    let (plugin, _) = lambda_ui::fake::fake_plugins().remove(0);
    let mut fx = lambda_model::FxInstance::plugin(
        lambda_model::FxId::generate(),
        lambda_model::Width::Mono,
        plugin,
    );
    let data = fx.plugin.as_mut().unwrap();
    data.values.0.insert(lambda_model::PluginParamId(2), 0.25);
    data.reserve = 32;
    let id = fx.id;
    show.channels[1].inserts[1] = Some(id);
    show.fx.push(fx);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().insert = Some(1);
    ui.open(Screen::Strip);
    let page = ui.frames(3);
    for text in [
        "Glue Compressor",
        "Latency reserve: 32 frames",
        "Threshold",
        "Mix",
        "Mode",
        "0.25",
        "0.50",
    ] {
        assert!(contains(&page, text), "{text}");
    }
    let label = find(&page, "Mix");
    let track = Pos2::new(label.left() + 120.0, label.center().y + 14.0);
    ui.modifiers = egui::Modifiers::COMMAND;
    ui.click(track);
    ui.frames(2);
    let mix = |show: &Show| {
        show.fx(id).unwrap().plugin.as_ref().unwrap().values.0[&lambda_model::PluginParamId(2)]
    };
    assert_eq!(
        mix(&fake.show()).to_bits(),
        1.0_f32.to_bits(),
        "Command-click sets the default"
    );
}

/// True if some painted line is exactly `text`.
fn shows(painted: &[Painted], text: &str) -> bool {
    painted.iter().any(|line| line.text == text)
}

/// The layer letters on the rail, top to bottom.
fn rail_letters(painted: &[Painted]) -> Vec<&str> {
    painted
        .iter()
        .filter(|line| line.rect.left() < 90.0 && line.rect.top() < 800.0)
        .filter(|line| line.text.chars().all(|c| c.is_ascii_uppercase()))
        .map(|line| line.text.as_str())
        .collect()
}

/// The mixer and the name bar show one layer of a fixed size. The rail
/// picks the layer by its letter; a new size keeps the first strip of the
/// shown layer in view; bus layers follow the input layers.
#[test]
fn layers_page_the_strips() {
    let mut show = demo_show();
    for number in 4..=10_u128 {
        show.channels.push(Channel::new(
            ChannelId(Uuid::from_u128(0x100 + number)),
            format!("Ch {number}"),
            Width::Mono,
            InsertCount::Four,
        ));
    }
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    assert!(
        shows(&painted, "Kick") && shows(&painted, "Ch 10"),
        "12 fit all 10"
    );
    assert_eq!(rail_letters(&painted), ["A", "B"]);

    // The size toggles are the lowest "8", "12" and "16" in the rail.
    let size = |painted: &[Painted], text: &str| {
        painted
            .iter()
            .filter(|line| line.text == text && line.rect.left() < 90.0)
            .max_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
            .map(|line| line.rect.center())
            .expect("the rail shows the sizes")
    };
    ui.click(size(&painted, "8"));
    let painted = ui.frames(2);
    assert!(shows(&painted, "Ch 8") && !shows(&painted, "Ch 9"));

    let painted = ui.click_text("B");
    assert!(shows(&painted, "Ch 9") && !shows(&painted, "Kick"));

    ui.click(size(&painted, "16"));
    let painted = ui.frames(2);
    assert!(
        shows(&painted, "Kick") && shows(&painted, "Ch 9"),
        "the layer that holds Ch 9 shows"
    );

    // At 16 columns, layer A holds all the channels and B the buses.
    let painted = ui.click_text("B");
    assert!(shows(&painted, "Aux") && !shows(&painted, "Kick"));
    assert!(shows(&painted, "Main"), "the main section stays");
}

/// Layers are the show's own. In edit mode a click on a name tile picks
/// the strip of its column. The first change makes a show's automatic
/// layers its own, in place, so the other columns keep their strips. New
/// layer takes the strips that are on no layer.
#[test]
fn custom_layers_live_in_the_show() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    assert!(fake.show().layers.layers.is_empty(), "automatic layers");

    ui.click_text("Edit");
    // The name bar's Kick tile is the lowest Kick.
    let painted = ui.frames(1);
    let kick = painted
        .iter()
        .filter(|line| line.text == "Kick")
        .max_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
        .map(|line| line.rect.center())
        .expect("the name bar shows Kick");
    ui.click(kick);
    let picker = ui.frames(2);
    assert!(contains(&picker, "Column 1"));
    ui.click(find(&picker, "03  Keys").center());
    ui.frames(2);
    let layers = fake.show().layers.layers;
    assert_eq!(layers.len(), 2, "both automatic layers became the show's");
    assert_eq!(
        layers[0].columns[..3],
        [
            Some(StripRef::Channel(KEYS)),
            Some(StripRef::Channel(VOX)),
            Some(StripRef::Channel(KEYS)),
        ]
    );

    ui.click_text("+ New");
    let layers = fake.show().layers.layers;
    assert_eq!(layers.len(), 3);
    assert_eq!(
        layers[2].columns,
        [Some(StripRef::Channel(KICK))],
        "Kick was on no layer"
    );
    let painted = ui.frames(2);
    assert_eq!(
        rail_letters(&painted),
        ["A", "B", "C"],
        "the new layer is C"
    );
}

/// The last committed transaction of the fake.
fn last_edits(fake: &FakeLink) -> Vec<Edit> {
    match fake.history().last().map(|delta| &delta.change) {
        Some(Change::Edits(edits)) => edits.clone(),
        other => panic!("the last change is not a transaction: {other:?}"),
    }
}

/// An empty show says in words that it has no main bus, and its one
/// action opens the add-bus form on a main bus.
#[test]
fn an_empty_show_says_it_has_no_main_bus() {
    let empty = Show::new(
        lambda_model::ShowId::generate(),
        "Empty",
        lambda_model::SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let fake = FakeLink::new(empty);
    let mut ui = Harness::new(&fake);
    let painted = ui.frames(4);
    assert!(contains(&painted, "No main bus"));
    assert!(
        contains(&painted, "+ Add bus"),
        "the main section offers it"
    );
    ui.click_text("Add main bus…");
    match &ui.app.view_mut().overlay {
        Some((Overlay::AddBus(form), _)) => assert_eq!(form.preset, BusPreset::Main),
        other => panic!("the add-bus form is not open: {other:?}"),
    }
    let painted = ui.frames(2);
    assert!(contains(&painted, "Send strips to it") && contains(&painted, "Patch outputs"));
}

/// Add bus on a show with channels and no main bus: one transaction adds
/// the main bus, a send from every channel and FX return, and the patch to
/// outputs 1 and 2.
#[test]
fn a_new_main_bus_gets_the_sends_and_the_outputs_in_one_transaction() {
    let mut show = demo_show();
    show.apply(&[Edit::RemoveBus(MAIN)]).unwrap();
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let before = fake.history().len();
    ui.click_text("+ Add bus");
    let painted = ui.frames(1);
    assert!(
        contains(&painted, "Send strips to it"),
        "the form is on Main"
    );
    ui.click_in_row("Cancel  Esc", "Add");
    assert_eq!(fake.history().len(), before + 1, "one transaction");
    let edits = last_edits(&fake);
    let show = fake.show();
    let main = show
        .buses
        .iter()
        .find(|bus| bus.preset == BusPreset::Main)
        .expect("the main bus is there");
    assert!(matches!(&edits[0], Edit::AddBus { bus, .. } if bus.id == main.id));
    for strip in [
        StripRef::Channel(KICK),
        StripRef::Channel(VOX),
        StripRef::Channel(KEYS),
    ]
    .into_iter()
    .chain([StripRef::Bus(support::VERB)])
    {
        let sends = show.strip(strip).unwrap().sends();
        assert!(
            sends.iter().any(|send| send.bus == main.id),
            "{strip:?} sends to main"
        );
    }
    let mon = show.bus(support::MON).unwrap();
    assert!(mon.sends.is_empty(), "an aux does not send to main");
    assert!(show.patch.outputs.contains(&OutputPatch {
        source: OutputSource::Bus(main.id),
        output: IoChannel(0),
    }));
}

/// Add channels with Patch inputs takes the next inputs that no channel
/// uses, in order, in the same transaction as the channels.
#[test]
fn new_channels_patch_the_next_free_inputs() {
    let mut show = demo_show();
    show.apply(&[
        Edit::PatchInput(InputPatch {
            channel: KICK,
            side: SourceSide::A,
            input: IoChannel(0),
        }),
        // Keys is stereo: inputs 3 and 4.
        Edit::PatchInput(InputPatch {
            channel: KEYS,
            side: SourceSide::A,
            input: IoChannel(2),
        }),
    ])
    .unwrap();
    let fake = FakeLink::new(show.clone());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let form = NewChannels {
        count: 2,
        ..NewChannels::for_show(&show)
    };
    assert!(form.patch_inputs, "on by default");
    ui.app.view_mut().overlay = Some((Overlay::AddChannels(form), Pos2::new(400.0, 200.0)));
    ui.frames(2);
    ui.click_in_row("Cancel  Esc", "Add");
    let edits = last_edits(&fake);
    let show = fake.show();
    let added: Vec<ChannelId> = show.channels[3..].iter().map(|ch| ch.id).collect();
    let patched = |id: ChannelId| {
        show.patch
            .inputs
            .iter()
            .find(|patch| patch.channel == id && patch.side == SourceSide::A)
            .map(|patch| patch.input)
    };
    assert_eq!(
        added.iter().map(|id| patched(*id)).collect::<Vec<_>>(),
        [Some(IoChannel(1)), Some(IoChannel(4))]
    );
    assert!(
        edits
            .iter()
            .any(|edit| matches!(edit, Edit::AddChannel { .. }))
            && edits.iter().any(|edit| matches!(edit, Edit::PatchInput(_))),
        "the channels and their patch are one transaction"
    );
}
