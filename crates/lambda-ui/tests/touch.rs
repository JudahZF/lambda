//! Sizes for a finger, touch input and narrow windows: every control that
//! acts during a show is at least 48 px each way; each fader follows its
//! own touch, so two move at once; the top bar keeps the engine status in
//! view in a narrow window; the mixer pages its columns when they do not
//! fit.

mod support;

use egui::{Event, Pos2, TouchDeviceId, TouchId, TouchPhase, Vec2};
use lambda_model::{Channel, ChannelId, Ramp, RecallScope, SceneId, StripRef, Width};
use lambda_protocol::{DspTime, EngineMessage, Telemetry};
use lambda_ui::screens::setup::Page;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, shows};
use support::{MON, VOX, demo_show};

fn touch(id: u64, phase: TouchPhase, pos: Pos2) -> Event {
    Event::Touch {
        device_id: TouchDeviceId(0),
        id: TouchId(id),
        phase,
        pos,
        force: None,
    }
}

/// Points on the fader tracks of the first two columns, Kick and Vox: right
/// of their "-60" marks, a little above them.
fn tracks(painted: &[Painted]) -> (Pos2, Pos2) {
    let mut marks: Vec<_> = painted
        .iter()
        .filter(|line| line.text == "-60")
        .map(|line| line.rect)
        .collect();
    marks.sort_by(|a, b| a.left().total_cmp(&b.left()));
    let at = |rect: egui::Rect| Pos2::new(rect.right() + 12.0, rect.center().y - 20.0);
    (at(marks[0]), at(marks[1]))
}

/// Two fingers that start on two faders move both at once, each by its own
/// travel. egui turns only the first touch into the pointer.
#[test]
fn two_touches_move_two_faders() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    let (kick, vox) = tracks(&painted);
    ui.frame(vec![
        touch(1, TouchPhase::Start, kick),
        touch(2, TouchPhase::Start, vox),
    ]);
    for step in 1..=6u8 {
        let up = Vec2::new(0.0, -10.0 * f32::from(step));
        let down = Vec2::new(0.0, 10.0 * f32::from(step));
        ui.frame(vec![
            touch(1, TouchPhase::Move, kick + up),
            touch(2, TouchPhase::Move, vox + down),
        ]);
    }
    ui.frame(vec![
        touch(1, TouchPhase::End, kick + Vec2::new(0.0, -60.0)),
        touch(2, TouchPhase::End, vox + Vec2::new(0.0, 60.0)),
    ]);
    ui.frames(2);
    let channels = fake.show().channels;
    assert!(channels[0].fader_db > 0.0, "Kick went up");
    assert!(channels[1].fader_db < 0.0, "Vox went down");
}

/// At 1024 points wide, with a mix on, the top bar still shows the engine
/// pill, DSP and the miss counters, in the window, and the mix. Its fold
/// is measured without a second layout, so each of its controls is in the
/// accessibility tree once.
#[test]
fn the_top_bar_keeps_the_engine_status_in_a_narrow_window() {
    let width = 1024.0;
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.size = Vec2::new(width, 800.0);
    ui.open(Screen::Mixer);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    fake.push(EngineMessage::Telemetry(Telemetry {
        block: DspTime {
            mean_ns: 1,
            max_ns: 1,
        },
        workers: Vec::new(),
        deadline_misses: 3,
        underruns: 1,
        tunnel: None,
        aes67: None,
    }));
    let painted = ui.frames(3);
    for text in ["Screen", "misses", "underruns", "Mix · Aux"] {
        let line = painted
            .iter()
            .find(|line| line.text == text)
            .unwrap_or_else(|| panic!("no {text:?} at {width}"));
        assert!(
            line.rect.right() <= width,
            "{text:?} is off screen at {width}"
        );
    }
    assert!(
        painted
            .iter()
            .any(|line| line.text.ends_with("Online") && line.rect.right() <= width),
        "no engine pill at {width}"
    );
    let ends = (ui.widgets.iter()).filter(|(_, label, _)| label == "End mix");
    assert_eq!(ends.count(), 1, "one End mix at {width}");
}

/// When the layer's columns do not fit at their least width, the mixer
/// shows them page by page: "1–4 of 12" and ‹ › at the rail's foot (so the
/// columns keep their height). At the desktop's width nothing pages.
#[test]
fn the_mixer_pages_its_columns_at_narrow_widths() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    assert!(!painted.iter().any(|line| line.text.starts_with("Columns")));
    ui.size = Vec2::new(1024.0, 768.0);
    let painted = ui.frames(3);
    assert!(shows(&painted, "1–4 of 12"));
    assert!(shows(&painted, "Kick") && shows(&painted, "Main"));
    let painted = ui.click_text("›");
    assert!(shows(&painted, "5–8 of 12"));
    assert!(!shows(&painted, "Kick"), "Kick is on the first page");
}

/// At 1024 points wide the mixer shows four columns a page. Right from the
/// fourth channel selects the fifth, whose column is on the next page: the
/// page follows, so Up then moves the fifth fader where it shows.
#[test]
fn the_mixer_page_follows_the_selection() {
    let fourth = ChannelId(uuid::Uuid::from_u128(0x14));
    let fifth = ChannelId(uuid::Uuid::from_u128(0x15));
    let mut show = demo_show();
    show.channels.push(Channel::new(fourth, "Gtr", Width::Mono));
    show.channels.push(Channel::new(fifth, "Bass", Width::Mono));
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1024.0, 768.0);
    ui.open(Screen::Mixer);
    ui.app.view_mut().select(StripRef::Channel(fourth));
    let painted = ui.frames(2);
    assert!(shows(&painted, "1–4 of 12"));
    let painted = ui.key(egui::Key::ArrowRight);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(fifth)));
    assert!(shows(&painted, "5–8 of 12"), "the page follows");
    ui.key(egui::Key::ArrowUp);
    let moved = fake
        .show()
        .channels
        .iter()
        .find(|ch| ch.id == fifth)
        .cloned();
    assert!(moved.is_some_and(|ch| ch.fader_db > 0.0), "the key acts");
}

/// The top bar names the last recalled scene and the next scene, and a
/// click on it opens the Scenes screen.
#[test]
fn the_top_bar_reads_the_last_and_next_scene() {
    let mut show = demo_show();
    for (id, number, name) in [(0x51, 1, "Intro"), (0x52, 2, "Verse")] {
        let id = SceneId(uuid::Uuid::from_u128(id));
        let scene = show
            .capture_scene(id, number, name, Ramp::ZERO, RecallScope::everything())
            .unwrap();
        show.scenes.push(scene);
    }
    show.pointers.last = Some(show.scenes[0].id);
    show.pointers.next = Some(show.scenes[1].id);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    assert!(shows(&painted, "Last 1 Intro") && shows(&painted, "Next 2 Verse"));
    ui.click_text("Next 2 Verse");
    assert_eq!(ui.app.view_mut().screen, Screen::Scenes);
}

/// How a place of the walk scrolls: what may lie outside the window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scroll {
    /// Nothing: every control is inside the window.
    No,
    /// Up and down: every control is inside the window's width.
    Down,
    /// Both ways.
    Both,
}

/// An enabled control of the last frame: its role, label and rectangle.
type Control = (egui::accesskit::Role, String, egui::Rect);

/// The enabled controls of the last frame (buttons, switches, sliders,
/// pickers and text fields).
fn controls(ui: &Harness) -> Vec<Control> {
    use egui::accesskit::Role;
    (ui.widgets.iter())
        .filter(|(role, ..)| {
            matches!(
                role,
                Role::Button | Role::CheckBox | Role::Slider | Role::ComboBox | Role::TextInput
            )
        })
        .cloned()
        .collect()
}

/// The faults of the last frame at `place`, in words: a control under 48
/// px either way (for a control that takes a finger around a smaller look,
/// the area that takes it); a control that the place cannot scroll to (out
/// of the window, or out of its width when it scrolls only up and down);
/// two controls whose areas overlap without one holding the other (a
/// finger hits both: rows that overlap, or two small controls that each
/// take a finger around them); and a control whose label is cut. The
/// overlap and cut checks see only controls that show: a control that a
/// scroll area or a panel hides paints nothing inside its area, as its
/// clip shows it. Controls in `base` (the screen under a popover) are left
/// out of the overlap check.
fn faults(
    ui: &Harness,
    painted: &[Painted],
    place: &str,
    scroll: Scroll,
    base: &[Control],
) -> Vec<String> {
    use egui::accesskit::Role;
    let size = ui.size;
    let all = controls(ui);
    // A button, a switch or a picker shows when its label does (a widget
    // that a clip hides paints none); a fader, a track or a field, which
    // paint no label, when a shape of their own does.
    let seen = |control: &Control| {
        let area = control.2.expand(1.0);
        // A field paints its frame over its whole area: a small shape of
        // a bar over a field that scrolled out of view is not the field.
        if control.0 == Role::TextInput {
            let half = control.2.area() / 2.0;
            return (ui.shown.iter())
                .any(|shown| area.contains_rect(*shown) && shown.area() >= half);
        }
        // A slider shows when a shape as wide as half of it shows (its
        // track or its dial) over its middle, not a small shape of another
        // panel in its area: a rotary control that the page's edge cuts
        // below its middle takes no finger there.
        if control.0 == Role::Slider {
            let half = control.2.width() / 2.0;
            let middle = control.2.center();
            // A shape of another control in its area (a chip of the name
            // bar over a rotary control that scrolled under the bar) is not
            // its own.
            let other = |shown: &egui::Rect| {
                (all.iter())
                    .any(|other| other.2.contains_rect(*shown) && !other.2.contains_rect(control.2))
            };
            return (ui.shown.iter()).any(|shown| {
                area.contains_rect(*shown)
                    && shown.width() >= half
                    && shown.contains(middle)
                    && !other(shown)
            });
        }
        (painted.iter())
            .any(|line| line.shown && line.text == control.1 && area.contains(line.rect.center()))
    };
    let mut found = Vec::new();
    let mut fault = |what: &str, control: &Control| {
        let (role, label, rect) = control;
        found.push(format!(
            "{size:?} {place}: {what}: {role:?} {label:?} {rect:?}"
        ));
    };
    for control in &all {
        let rect = control.2;
        if rect.width() < 47.5 || rect.height() < 47.5 {
            fault("under 48 px", control);
        }
        let out_across = rect.left() < -0.5 || rect.right() > size.x + 0.5;
        let out_down = rect.top() < -0.5 || rect.bottom() > size.y + 0.5;
        let unreachable = match scroll {
            Scroll::No => out_across || out_down,
            Scroll::Down => out_across,
            Scroll::Both => false,
        };
        if unreachable {
            fault("cannot be reached", control);
        }
        let cut = seen(control)
            && (painted.iter()).any(|line| {
                line.cut && line.text == control.1 && rect.contains(line.rect.center())
            });
        if cut {
            fault("its label is cut", control);
        }
    }
    let own: Vec<&Control> = (all.iter())
        .filter(|control| !base.contains(control) && seen(control))
        .collect();
    for (at, a) in own.iter().enumerate() {
        for b in &own[at + 1..] {
            let both = a.2.intersect(b.2);
            let held = a.2.contains_rect(b.2) || b.2.contains_rect(a.2);
            if both.width() > 1.0 && both.height() > 1.0 && !held {
                fault(&format!("overlaps {:?} {:?}", b.1, b.2), a);
            }
        }
    }
    // A place that does not scroll shows every box whole: a button that a
    // block or its panel cuts in part is a fault.
    if scroll == Scroll::No {
        for rect in &ui.cut {
            found.push(format!(
                "{size:?} {place}: a box {rect:?} is cut by its panel"
            ));
        }
    }
    // Under a popover only its controls count; on a screen alone, its texts.
    if base.is_empty() {
        found.extend(crossing(painted, &ui.boxes, &format!("{size:?} {place}")));
    }
    found
}

/// Texts that something else crosses, in words: two texts, or a box (a
/// chip, a button) that covers part of a text, as a chip over a name or a
/// flag over the next tile. A box that holds the text whole, or that the
/// text's line holds, is its own background or a mark in the line.
fn crossing(painted: &[Painted], shapes: &[egui::Rect], place: &str) -> Vec<String> {
    let texts: Vec<&Painted> = (painted.iter())
        .filter(|line| line.shown && !line.text.trim().is_empty())
        .collect();
    let mut found = Vec::new();
    for line in &texts {
        // The glyphs' part of the line: a box that only touches its
        // padding does not cover it.
        let glyphs = line.rect.shrink2(Vec2::new(1.0, 2.0));
        for shape in shapes {
            let both = glyphs.intersect(*shape);
            let boxy = shape.width() >= 12.0;
            let held =
                shape.expand(1.0).contains_rect(line.rect) || line.rect.contains_rect(*shape);
            if boxy && !held && both.width() > 2.0 && both.height() > 1.0 {
                found.push(format!(
                    "{place}: a box {shape:?} covers part of {:?} {:?}",
                    line.text, line.rect
                ));
            }
        }
    }
    for (at, a) in texts.iter().enumerate() {
        for b in &texts[at + 1..] {
            let both = a.rect.intersect(b.rect);
            let same = a.text == b.text && a.rect == b.rect;
            if !same && both.width() > 2.0 && both.height() > 3.0 {
                found.push(format!(
                    "{place}: text {:?} {:?} crosses {:?} {:?}",
                    a.text, a.rect, b.text, b.rect
                ));
            }
        }
    }
    found
}

/// A preamp on Kick's input that this engine owns, as the host reports it.
fn preamp_fake() -> FakeLink {
    use lambda_model::{InputPatch, IoChannel, Preamp, PreampId, PreampTarget, PreampValues};
    let target = PreampTarget::Local {
        device: "stage".into(),
        input: 0,
    };
    let values = PreampValues {
        gain_db: 40.0,
        pad: false,
        phantom: false,
        high_pass_hz: None,
    };
    let mut show = demo_show();
    let eq = lambda_model::FxId(uuid::Uuid::from_u128(0x99));
    show.fx.push(lambda_model::FxInstance::new(
        eq,
        lambda_model::FxKind::Eq4,
        lambda_model::Width::Mono,
    ));
    show.channels[0].inserts[0] = Some(eq);
    // A long name, so a chip in the name tile that crossed it would show.
    show.channels[0].name = "Kick Drum In".into();
    show.patch.inputs.push(InputPatch {
        channel: support::KICK,
        side: lambda_model::SourceSide::A,
        input: IoChannel(0),
    });
    show.preamps.push(Preamp {
        id: PreampId(uuid::Uuid::from_u128(0xa1)),
        target: target.clone(),
        values,
        link: Vec::new(),
    });
    show.gangs.push(lambda_model::Gang {
        id: lambda_model::GangId(uuid::Uuid::from_u128(0xb1)),
        name: "Toms".into(),
        colour: lambda_model::Colour::default(),
        members: vec![support::KICK, VOX],
        links: lambda_model::LinkSet::default(),
        suspended: false,
    });
    // A NOM group, so the walk sees the automixer's member columns.
    let mut panel = lambda_model::AutomixGroup::new(
        lambda_model::AutomixGroupId(uuid::Uuid::from_u128(0xc1)),
        "Panel",
    );
    panel.mode = lambda_model::AutomixMode::Nom;
    panel.members = vec![
        lambda_model::AutomixMember::new(support::KICK),
        lambda_model::AutomixMember::new(VOX),
    ];
    show.automix.push(panel);
    let fake = FakeLink::new(show);
    fake.send_host(preamp_report(target, values));
    fake.push(EngineMessage::Recorder(Box::new(recorder_with_files())));
    fake
}

/// The host report of [`preamp_fake`]: this engine owns the preamp on
/// `target`, at `values`.
fn preamp_report(
    target: lambda_model::PreampTarget,
    values: lambda_model::PreampValues,
) -> lambda_protocol::HostReport {
    use lambda_model::IoChannel;
    use lambda_protocol::{
        ClockReport, GainSpan, HostReport, InputReport, PreampOffer, PreampReport,
    };
    HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: None,
        devices: None,
        vm: None,
        preamps: vec![PreampReport {
            target,
            name: "Stage 1".into(),
            inputs: vec![IoChannel(0)],
            offer: PreampOffer {
                gain: vec![GainSpan {
                    min: 10.0,
                    max: 60.0,
                    step: 1.0,
                }],
                pad: true,
                phantom: true,
                high_pass: None,
                pad_settle_ms: 0,
            },
            state: Some(values),
            owner: true,
            unconfirmed: Vec::new(),
            phantom_differs: None,
        }],
        compensation: None,
        renderers: Vec::new(),
        drivers: Vec::new(),
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    }
}

/// A recorder with two files and no take.
fn recorder_with_files() -> lambda_protocol::RecorderState {
    let file = |name: &str| lambda_protocol::RecordingFile {
        name: name.to_owned(),
        tracks: 8,
        rate: 48_000,
        format: lambda_protocol::SampleFormat::Int24,
        frames: 48_000 * 90,
        bytes: 8 * 3 * 48_000 * 90,
        lost: 0,
        kind: lambda_protocol::FileKind::Wav,
    };
    lambda_protocol::RecorderState {
        tracks: 8,
        players: 8,
        files: vec![file("soundcheck.wav"), file("show-2026-11-25.wav")],
        ..lambda_protocol::RecorderState::default()
    }
}

/// A place of the walk: its name, screen, how it scrolls, its popover,
/// and what else the view needs.
type Step = (
    &'static str,
    Screen,
    Scroll,
    Option<lambda_ui::Overlay>,
    &'static dyn Fn(&mut lambda_ui::View),
);

/// The places of the walk, with the gang and the channel of the popovers.
#[allow(clippy::too_many_lines, reason = "a table: one entry per place")]
fn steps(gang: lambda_model::GangId, kick: lambda_model::ChannelId) -> [Step; 29] {
    use lambda_ui::Overlay;
    use lambda_ui::screens::patch::PatchMode;
    [
        ("mixer", Screen::Mixer, Scroll::No, None, &|_| {}),
        ("strip EQ", Screen::Strip, Scroll::Down, None, &|view| {
            view.insert = Some(0);
        }),
        (
            "strip compressor",
            Screen::Strip,
            Scroll::Down,
            None,
            &|view| {
                view.insert = Some(1);
            },
        ),
        ("meters", Screen::Meters, Scroll::Down, None, &|_| {}),
        ("patch list", Screen::Patch, Scroll::Down, None, &|view| {
            view.patch.mode = PatchMode::List;
        }),
        ("patch matrix", Screen::Patch, Scroll::Both, None, &|view| {
            view.patch.mode = PatchMode::Matrix;
        }),
        // A tapped cross point (the walk taps it): the bar with Apply and
        // Cancel.
        (
            "patch matrix pick",
            Screen::Patch,
            Scroll::Both,
            None,
            &|view| {
                view.patch.mode = PatchMode::Matrix;
            },
        ),
        ("routing", Screen::Patch, Scroll::Both, None, &|view| {
            view.patch.mode = PatchMode::Routing;
        }),
        ("scenes", Screen::Scenes, Scroll::Both, None, &|_| {}),
        ("recorder", Screen::Recorder, Scroll::Down, None, &|_| {}),
        (
            "setup running show",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::RunningShow.section();
                view.setup.page = Some(Page::RunningShow);
            },
        ),
        (
            "setup library",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Library.section();
                view.setup.page = Some(Page::Library);
            },
        ),
        (
            "setup devices",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Devices.section();
                view.setup.page = Some(Page::Devices);
            },
        ),
        (
            "setup preamps",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Preamps.section();
                view.setup.page = Some(Page::Preamps);
            },
        ),
        (
            "setup drivers",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Drivers.section();
                view.setup.page = Some(Page::Drivers);
            },
        ),
        ("setup midi", Screen::Setup, Scroll::Down, None, &|view| {
            view.setup.section = Page::Midi.section();
            view.setup.page = Some(Page::Midi);
        }),
        (
            "setup surface",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Surface.section();
                view.setup.page = Some(Page::Surface);
            },
        ),
        ("setup osc", Screen::Setup, Scroll::Down, None, &|view| {
            view.setup.section = Page::Osc.section();
            view.setup.page = Some(Page::Osc);
        }),
        (
            "setup session",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Session.section();
                view.setup.page = Some(Page::Session);
            },
        ),
        (
            "setup plug-ins",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Plugins.section();
                view.setup.page = Some(Page::Plugins);
            },
        ),
        ("setup status", Screen::Setup, Scroll::Down, None, &|view| {
            view.setup.section = Page::Status.section();
            view.setup.page = Some(Page::Status);
        }),
        (
            "setup clients",
            Screen::Setup,
            Scroll::Down,
            None,
            &|view| {
                view.setup.section = Page::Clients.section();
                view.setup.page = Some(Page::Clients);
            },
        ),
        (
            "monitor",
            Screen::Mixer,
            Scroll::Down,
            Some(Overlay::Monitor),
            &|_| {},
        ),
        (
            "automixer",
            Screen::Mixer,
            Scroll::Down,
            Some(Overlay::Automix(None)),
            &|_| {},
        ),
        (
            "gang",
            Screen::Mixer,
            Scroll::Down,
            Some(Overlay::Gang(gang)),
            &|_| {},
        ),
        (
            "preamp",
            Screen::Mixer,
            Scroll::Down,
            Some(Overlay::Preamp(kick)),
            &|_| {},
        ),
        ("number pad", Screen::Mixer, Scroll::No, None, &|_| {}),
        // A touch on the engine's name: the on-screen keyboard.
        ("keyboard", Screen::Setup, Scroll::No, None, &|view| {
            view.setup.section = Page::Session.section();
            view.setup.page = Some(Page::Session);
        }),
        (
            "screen panel",
            Screen::Mixer,
            Scroll::Down,
            Some(Overlay::Screen),
            &|_| {},
        ),
    ]
}

/// Every enabled control of a show's screens and popovers, top bar and
/// name bar included, on a 1080p screen at 100 % and at 85 % (the
/// smallest window that the UI supports is 1920 × 1080), has none of the
/// faults of [`faults`]: each is at least 48 px
/// each way, in reach, whole and clear of the others. The places: the mixer with
/// its layer rail,
/// and with the number pad open over it; the on-screen keyboard over
/// Setup; the strip page with an EQ and
/// with a compressor; Meters; the Patch list, matrix (with the Play and
/// Rec groups) and routing; Scenes; the Recorder with files; each page of
/// Setup, with the remote clients open; the Monitor, automixer, gang and
/// preamp popovers and the Screen panel; and a Mix client's personal mix.
#[test]
fn show_time_controls_take_a_finger() {
    use lambda_model::GangId;
    use lambda_protocol::Access;
    let mut found = Vec::new();
    let (mut remote, mut pad, mut keyboard, mut picked) = (false, false, false, false);
    for size in [Vec2::new(1920.0, 1080.0), Vec2::new(1920.0, 1080.0) / 0.85] {
        let fake = preamp_fake();
        let mut ui = Harness::new(&fake);
        ui.ctx.enable_accesskit();
        ui.size = size;
        ui.app.view_mut().select(StripRef::Channel(support::KICK));
        let at = Pos2::new(16.0, 120.0);
        let steps = steps(GangId(uuid::Uuid::from_u128(0xb1)), support::KICK);
        let mut base = Vec::new();
        for (place, screen, scroll, overlay, set) in steps {
            let popover = overlay.is_some();
            let view = ui.app.view_mut();
            view.screen = screen;
            view.overlay = overlay.map(|overlay| (overlay, at));
            set(view);
            let mut painted = ui.frames(4);
            if place == "mixer" {
                base = controls(&ui);
            }
            if place == "setup clients"
                && let Some(line) = (painted.iter()).find(|line| line.text == "Show remote clients")
                && line.rect.right() <= size.x
            {
                ui.click(line.rect.center());
                painted = ui.frames(3);
                remote |= shows(&painted, "Hide remote clients");
            }
            if place == "patch matrix pick" {
                // The input grid's column number 3, and its first row's name
                // at the left under it.
                let column = (painted.iter())
                    .filter(|line| line.text == "3" && line.shown)
                    .min_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
                let row = column.and_then(|column| {
                    (painted.iter())
                        .filter(|line| {
                            line.shown
                                && line.rect.left() < 40.0
                                && line.rect.top() > column.rect.bottom()
                        })
                        .min_by(|a, b| a.rect.top().total_cmp(&b.rect.top()))
                });
                if let (Some(column), Some(row)) = (column, row) {
                    ui.click(egui::Pos2::new(column.rect.center().x, row.rect.center().y));
                    painted = ui.frames(3);
                    picked |= shows(&painted, "Apply");
                }
            }
            // The controls that a popover, the pad or the keyboard covers.
            let mut covered = popover.then(|| base.clone());
            if place == "number pad" {
                // Kick's level at the foot of its column: a tap opens the
                // number pad over the mixer.
                let level = (painted.iter())
                    .filter(|line| line.text == "0.0" && line.rect.bottom() < size.y - 80.0)
                    .min_by(|a, b| a.rect.left().total_cmp(&b.rect.left()))
                    .map(|line| line.rect.center());
                if let Some(level) = level {
                    ui.tap(level);
                    painted = ui.frames(3);
                    pad |= shows(&painted, "Default") && shows(&painted, "OK");
                    covered = Some(base.clone());
                }
            }
            if place == "keyboard" {
                // The engine's name, the topmost text field (the number
                // fields under it open the pad): a tap brings the keyboard
                // over the page.
                let field = (controls(&ui).into_iter())
                    .filter(|(role, ..)| *role == egui::accesskit::Role::TextInput)
                    .min_by(|a, b| a.2.top().total_cmp(&b.2.top()))
                    .map(|(.., rect)| rect.center());
                if let Some(field) = field {
                    let page = controls(&ui);
                    ui.tap(field);
                    painted = ui.frames(3);
                    keyboard |= lambda_ui::theme::keyboard::shows(&ui.ctx);
                    covered = Some(page);
                }
            }
            let under = covered.as_deref().unwrap_or_default();
            found.extend(faults(&ui, &painted, place, scroll, under));
        }
        ui.app.view_mut().overlay = None;
        lambda_ui::theme::pad::cancel(&ui.ctx);
        fake.set_access(Access::Mix(vec![MON]));
        let painted = ui.frames(4);
        found.extend(faults(&ui, &painted, "personal mix", Scroll::Down, &[]));
    }
    assert!(remote, "the walk opened the remote clients");
    assert!(pad, "the walk opened the number pad");
    assert!(keyboard, "the walk brought the on-screen keyboard");
    assert!(picked, "the walk tapped a cross point of the matrix");
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The display scale of the Screen panel is the zoom of the whole UI,
/// and the app has the choice for the program around it to keep. A 1920 px
/// window offers 85 and 100 % only, the steps that leave 1920 layout
/// pixels: 120 % and up are faint, say why, and take no click; a stored
/// 120 % falls back to 100 % there. A change asks "Keep this size?": with
/// no answer in 10 s it goes back; Keep keeps it. A 3840 px window offers
/// 150 %, which draws 1.5 screen pixels for each layout pixel.
#[test]
fn the_screen_panel_scales_the_ui_by_the_steps_that_fit() {
    use lambda_ui::DisplayScale::{X85, X100, X120, X150};
    let fake = preamp_fake();
    let mut ui = Harness::new(&fake);
    ui.app.view_mut().scale = X120;
    ui.open(Screen::Mixer);
    let painted = ui.click_text("Screen");
    assert_eq!(ui.app.display_scale(), X100, "120 % does not fit");
    assert!(shows(&painted, "85 %") && shows(&painted, "120 %"));
    assert!(shows(
        &painted,
        "120 %, 150 % and 200 % need a wider window."
    ));
    ui.click_text("120 %");
    assert_eq!(
        ui.app.display_scale(),
        X100,
        "a step that does not fit is off"
    );
    let painted = ui.click_text("85 %");
    assert_eq!(ui.app.display_scale(), X85);
    assert!(shows(&painted, "Keep this size?"));
    ui.time += 10.0;
    ui.frames(2);
    assert_eq!(ui.app.display_scale(), X100, "no answer goes back");
    // The panel finds its place at the new scale.
    ui.frames(4);
    ui.click_text("85 %");
    ui.click_text("Keep");
    ui.time += 10.0;
    ui.frames(2);
    assert_eq!(ui.app.display_scale(), X85, "Keep keeps it");

    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(3840.0, 2160.0);
    ui.open(Screen::Mixer);
    ui.click_text("Screen");
    ui.click_text("150 %");
    ui.click_text("Keep");
    assert_eq!(ui.app.display_scale(), X150);
    assert!((ui.ctx.pixels_per_point() - 1.5).abs() < f32::EPSILON);
}

/// A popover is as tall as the window lets it be, not egui's first 400
/// px: at 1024 × 900 the automixer's Gain sharing row, more than 400 px
/// under the popover's top, shows without a scroll (the popover starts
/// under the top bar).
#[test]
fn a_popover_uses_the_window_height() {
    let fake = preamp_fake();
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1024.0, 900.0);
    ui.app.view_mut().overlay = Some((lambda_ui::Overlay::Automix(None), Pos2::new(300.0, 140.0)));
    let painted = ui.frames(4);
    let row = (painted.iter()).find(|line| line.text == "Gain sharing" && line.shown);
    assert!(
        row.is_some_and(|line| line.rect.top() > 140.0 + 400.0),
        "the popover's lower rows show"
    );
}

/// A place of the Scenes walk: its name and what the view needs.
type Place<'a> = (&'static str, &'a dyn Fn(&mut lambda_ui::View));

/// A show of 40 strips and 30 scenes: a cue list that holds scene 3 twice
/// is active, and scene 1 has an action after recall.
fn scenes_fake() -> (FakeLink, lambda_model::CueListId) {
    use lambda_model::{Channel, ChannelId, CueList, CueListId, ListCue, ListCueId, Width};
    let mut show = demo_show();
    let mut index = 0;
    while show.channels.len() + show.buses.len() < 40 {
        index += 1;
        let channel = ChannelId(uuid::Uuid::from_u128(0x1000 + index));
        (show.channels).push(Channel::new(channel, format!("Ch {index}"), Width::Mono));
    }
    for number in 1..=30_u16 {
        let id = SceneId(uuid::Uuid::from_u128(0x2000 + u128::from(number)));
        let scene = show
            .capture_scene(
                id,
                number,
                format!("Scene {number}"),
                Ramp::ZERO,
                RecallScope::everything(),
            )
            .unwrap();
        show.scenes.push(scene);
    }
    show.scenes[0].actions = vec![lambda_model::SoftKeyAction::ClearSolo];
    let list = CueListId(uuid::Uuid::from_u128(0x3000));
    let cues = ([2_u16, 0, 2, 11].into_iter().enumerate())
        .map(|(at, scene)| ListCue {
            id: ListCueId(uuid::Uuid::from_u128(0x3100 + at as u128)),
            scene: show.scenes[usize::from(scene)].id,
            number: format!("{}.5", scene + 1),
            name: String::new(),
        })
        .collect();
    show.cue_lists.push(CueList {
        id: list,
        name: "Act 1".into(),
        cues,
    });
    show.pointers = show.activate_pointers(Some(list)).unwrap();
    show.validate().unwrap();
    (FakeLink::new(show), list)
}

/// The Scenes screen at 1024 × 768, with 40
/// strips, 30 scenes and an active cue list: on each tab (the scene, the
/// scope editor of the scene and of the safes, the tools with picked
/// scenes, and the cue list editor), Go, the list and every control have
/// none of the faults of [`faults`]. Go stays in the window.
#[test]
fn the_scenes_screen_is_touch_size_in_a_narrow_window() {
    use lambda_ui::screens::scene_tools::Range;
    use lambda_ui::screens::scenes::{SceneTab, ScopeOf};
    let mut found = Vec::new();
    let size = Vec2::new(1024.0, 768.0);
    let (fake, list) = scenes_fake();
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.size = size;
    ui.open(Screen::Scenes);
    let places: [Place<'_>; 5] = [
        ("scene", &|view| view.scenes.tab = SceneTab::Scene),
        ("scope", &|view| view.scenes.tab = SceneTab::Scope),
        ("safes", &|view| view.scenes.scope = ScopeOf::Safes),
        ("tools", &|view| {
            view.scenes.tab = SceneTab::Tools;
            view.scenes.tools.range = Range::Picked(Vec::new());
        }),
        ("cue lists", &|view| {
            view.scenes.tab = SceneTab::Lists;
            view.scenes.lists.editing = Some(list);
        }),
    ];
    for (place, set) in places {
        set(ui.app.view_mut());
        let painted = ui.frames(4);
        let go = (ui.widgets.iter()).find(|(_, label, _)| label.starts_with("Go: Q 3.5"));
        let go = go.map(|(_, _, rect)| *rect);
        assert!(
            go.is_some_and(|go| go.bottom() <= size.y && go.height() >= 64.0),
            "Go at {size:?} {place}: {go:?}"
        );
        found.extend(faults(
            &ui,
            &painted,
            &format!("scenes {place}"),
            Scroll::Both,
            &[],
        ));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Every fader that the mixer shows has the largest share of its column:
/// strips, Main and Cue, the sends of a mix, a DCA spill and the personal
/// mix, on a 1080p screen at 100 % and at 85 % (the smallest window that
/// the UI supports is 1920 × 1080). Each has at least 40 % of its column's
/// height, and at 100 % a strip fader at least 340 points of travel.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one fixture for every size and state"
)]
fn every_fader_has_its_share_of_the_column() {
    use lambda_model::{Change, Edit, GroupRef, StripRef};
    let sizes = [Vec2::new(1920.0, 1080.0), Vec2::new(1920.0, 1080.0) / 0.85];
    let mut found = Vec::new();
    for size in sizes {
        for state in ["layer", "mix", "spill", "personal"] {
            let fake = preamp_fake();
            let dca = lambda_ui::edits::new_dca(&fake.show());
            let Edit::AddDca { dca: ref added, .. } = dca else {
                panic!("a DCA edit");
            };
            let id = added.id;
            fake.commit(Change::Edits(vec![
                dca.clone(),
                Edit::SetMember {
                    group: GroupRef::Dca(id),
                    strip: StripRef::Channel(support::KICK),
                    member: true,
                },
            ]));
            let mut ui = Harness::new(&fake);
            ui.ctx.enable_accesskit();
            ui.size = size;
            ui.open(Screen::Mixer);
            match state {
                "mix" => ui.app.view_mut().toggle_mix(StripRef::Bus(MON)),
                "spill" => ui.app.view_mut().toggle_spill(id),
                "personal" => fake.set_access(lambda_protocol::Access::Mix(vec![MON])),
                _ => {}
            }
            ui.frames(4);
            // Each fader against its column: the tallest narrow painted box
            // that holds the fader whole (the column's card, not a panel).
            let faders: Vec<egui::Rect> = (ui.widgets.iter())
                .filter(|(_, label, _)| label == "Fader")
                .map(|(_, _, rect)| *rect)
                .collect();
            if faders.is_empty() {
                found.push(format!("{size:?} {state}: no fader"));
            }
            for fader in faders {
                let column = (ui.shown.iter())
                    .filter(|shape| shape.contains_rect(fader) && shape.width() < 300.0)
                    .map(egui::Rect::height)
                    .fold(fader.height(), f32::max);
                if fader.height() < 0.4 * column {
                    found.push(format!("{size:?} {state}: {} of {column}", fader.height()));
                }
            }
            if size == Vec2::new(1920.0, 1080.0) && state == "layer" {
                let most = (ui.widgets.iter())
                    .filter(|(_, label, _)| label == "Fader")
                    .map(|(_, _, rect)| rect.height())
                    .fold(0.0, f32::max);
                if most < 340.0 {
                    found.push(format!("{size:?}: a strip fader has {most} of travel"));
                }
            }
        }
    }
    // Every notice and state at once on a 1080p screen at 100 %: a show
    // recovery, the network's warning, both protection limits, solo in
    // place and a take. The notices take one row, and a strip fader keeps
    // 250 points.
    let mut show = demo_show();
    show.cue_b.solo_in_place = true;
    show.channels[0].solo_b = lambda_model::Solo::Pfl;
    let fake = FakeLink::new(show);
    fake.push(EngineMessage::Recorder(Box::new(
        lambda_protocol::RecorderState {
            tracks: 2,
            recording: Some(lambda_protocol::Recording {
                file: Some("take.wav".into()),
                tracks: 2,
                format: lambda_protocol::SampleFormat::Int24,
                frames: 48_000 * 60,
                dropped: 0,
                levels: Vec::new(),
            }),
            ..lambda_protocol::RecorderState::default()
        },
    )));
    fake.send_host(lambda_protocol::HostReport {
        recovery: Some(lambda_protocol::ShowRecovery {
            reason: "the show file did not read".into(),
            moved: vec!["shows/sunday.lshow".into()],
            generation: Some(2),
            lost_scenes: Vec::new(),
        }),
        ..unprotected()
    });
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.size = Vec2::new(1920.0, 1080.0);
    ui.host.notices.push(lambda_ui::HostNotice {
        level: lambda_ui::NoticeLevel::Warn,
        title: "Network",
        message: "The secondary link is down.".into(),
        actions: Vec::new(),
    });
    ui.open(Screen::Mixer);
    ui.frames(4);
    let most = (ui.widgets.iter())
        .filter(|(_, label, _)| label == "Fader")
        .map(|(_, _, rect)| rect.height())
        .fold(0.0, f32::max);
    if most < 250.0 {
        found.push(format!(
            "every notice at 1920 × 1080: a strip fader has {most} of travel"
        ));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The tiles of the name bar follow one rule: when one name does not fit
/// beside its number, no tile shows its number, and every name shows.
#[test]
fn the_name_bar_shows_numbers_on_every_tile_or_none() {
    let mut show = demo_show();
    show.channels[0].name = "Kick Drum Inside".into();
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1280.0, 800.0);
    let painted = ui.open(Screen::Mixer);
    let bar =
        |text: &str| (painted.iter()).any(|line| line.text == text && line.rect.top() > 710.0);
    assert!(bar("Vox") && bar("Keys"), "the names show");
    assert!(
        !bar("01") && !bar("02") && !bar("03"),
        "no tile shows its number"
    );
    ui.size = Vec2::new(3200.0, 1000.0);
    let painted = ui.frames(3);
    let bar =
        |text: &str| (painted.iter()).any(|line| line.text == text && line.rect.top() > 910.0);
    assert!(
        bar("01") && bar("02"),
        "with room, every tile shows its number"
    );
}

/// Every strip column of the mixer has the same number of insert rows (the
/// most FX on a shown strip, plus "+ FX", at least three), so the switches
/// under them line up across the layer and the faders get the room.
#[test]
fn the_insert_rows_line_up_across_the_layer() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    // The layer's three channels (the main section sits under its own
    // row of buttons).
    let mut lines: Vec<&Painted> = (painted.iter())
        .filter(|line| line.text == "Mute")
        .collect();
    lines.sort_by(|a, b| a.rect.left().total_cmp(&b.rect.left()));
    let mutes: Vec<f32> = lines.iter().take(3).map(|line| line.rect.top()).collect();
    assert_eq!(mutes.len(), 3, "a Mute per channel");
    assert!(
        mutes.iter().all(|top| (top - mutes[0]).abs() < 0.5),
        "the Mute rows line up: {mutes:?}"
    );
    // Three rows (Kick's compressor, "+ FX", one more): no eighth slot.
    assert!(!(painted.iter()).any(|line| line.text == "8" && line.rect.top() < mutes[0]));
}

/// The safety states stay in reach in a narrow window: at 1024 points in a
/// mix, with solo in place, the generator, the virtual soundcheck and a
/// take all on, each action (Disarm, Turn off, Return to live) shows whole
/// in the window, or one "N warnings" switch does and its list holds them.
#[test]
fn safety_actions_stay_in_reach_in_a_narrow_window() {
    use lambda_model::{Solo, StripRef};
    let width = 1024.0;
    let mut show = demo_show();
    show.cue_b.solo_in_place = true;
    show.channels[0].solo_b = Solo::Pfl;
    show.generator.on = true;
    show.soundcheck.before = Some(Vec::new());
    let fake = FakeLink::new(show);
    fake.push(EngineMessage::Recorder(Box::new(
        lambda_protocol::RecorderState {
            tracks: 2,
            recording: Some(lambda_protocol::Recording {
                file: Some("take.wav".into()),
                tracks: 2,
                format: lambda_protocol::SampleFormat::Int24,
                frames: 48_000 * 60,
                dropped: 0,
                levels: Vec::new(),
            }),
            ..lambda_protocol::RecorderState::default()
        },
    )));
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(width, 844.0);
    ui.open(Screen::Mixer);
    ui.app.view_mut().toggle_mix(StripRef::Bus(MON));
    let mut painted = ui.frames(4);
    let inside = |painted: &[Painted], text: &str| {
        (painted.iter()).any(|line| {
            line.text == text && line.shown && line.rect.right() <= width && line.rect.left() >= 0.0
        })
    };
    if let Some(warnings) = (painted.iter()).find(|line| line.text.ends_with(" warnings")) {
        assert!(
            warnings.rect.right() <= width,
            "{width}: the switch is in the window"
        );
        let at = warnings.rect.center();
        ui.click(at);
        painted = ui.frames(2);
    }
    for action in ["Disarm", "Turn off", "Return to live"] {
        assert!(inside(&painted, action), "{width}: {action} is in reach");
    }
}

/// Every popover is bounded by the window and scrolls inside: with 40
/// channels at 1280 × 800, the Monitor popover's last
/// controls (its solo-safe list and Close) come into view by a scroll in
/// the popover.
#[test]
fn a_long_popover_scrolls_inside_the_window() {
    let (fake, _) = scenes_fake();
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1280.0, 800.0);
    ui.open(Screen::Mixer);
    ui.app.view_mut().overlay = Some((lambda_ui::Overlay::Monitor, Pos2::new(400.0, 100.0)));
    ui.frames(4);
    let painted = ui.scroll(Pos2::new(560.0, 400.0), Vec2::new(0.0, -4000.0));
    let shown = |text: &str| {
        (painted.iter()).any(|line| line.text == text && line.shown && line.rect.bottom() <= 800.0)
    };
    assert!(shown("Close"), "Close is in reach");
    assert!(shown("Input solo overrides bus solo"));
}

/// The layer rail never cuts a button: with 40 strips in a mix on a short
/// tablet window (the top bar has two rows), more layers than fit, the
/// layer list stops at a whole button over the rail's foot, says "More ▾",
/// and no box of the mixer is cut by its panel.
#[test]
fn the_layer_rail_shows_whole_buttons_only() {
    let (fake, _) = scenes_fake();
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1024.0, 640.0);
    ui.open(Screen::Mixer);
    ui.app
        .view_mut()
        .toggle_mix(lambda_model::StripRef::Bus(MON));
    let painted = ui.frames(4);
    assert!(ui.cut.is_empty(), "cut boxes: {:?}", ui.cut);
    assert!(
        shows(&painted, "More ▾"),
        "the rail says that more layers scroll"
    );
}

/// The top bar keeps its must-show items whole and its fold stable: the
/// real bar on the Mixer, Setup and Scenes, with a take running, in a mix,
/// a spill or neither, with 0 to 4 safety states and then the two
/// protection limits too, at every 20 points from 360 to 1700. The engine pill, the mix or spill state and
/// its exit, each safety action (or the one "N warnings" switch) and the
/// take's time show whole inside the bar and their clip, and frames 3 and
/// 4 draw the same bar.
#[test]
#[allow(clippy::too_many_lines, reason = "one fixture for every combination")]
fn the_top_bar_keeps_every_must_show_item() {
    let found: Vec<String> = std::thread::scope(|scope| {
        let runs: Vec<_> = [Screen::Mixer, Screen::Setup, Screen::Scenes]
            .into_iter()
            .map(|screen| scope.spawn(move || top_bar_faults(screen)))
            .collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap_or_else(|_| vec!["a run panicked".into()]))
            .collect()
    });
    let shown: Vec<&String> = found.iter().take(40).collect();
    assert!(found.is_empty(), "{} faults:\n{shown:#?}", found.len());
}

/// The faults of [`the_top_bar_keeps_every_must_show_item`] on `screen`.
#[allow(clippy::too_many_lines, reason = "one fixture for every combination")]
fn top_bar_faults(screen: Screen) -> Vec<String> {
    use lambda_model::{Change, Edit, GroupRef, Solo, StripRef};
    const LONG: &str = "A forty character name for a monitor mix";
    let mut found = Vec::new();
    for mode in ["none", "mix", "spill", "mix-long", "spill-long"] {
        for safety in 0..=5 {
            let mut show = demo_show();
            if mode == "mix-long"
                && let Some(bus) = show.buses.iter_mut().find(|bus| bus.id == MON)
            {
                LONG.clone_into(&mut bus.name);
            }
            if safety >= 1 {
                show.cue_b.solo_in_place = true;
                show.channels[0].solo_b = Solo::Pfl;
            }
            show.generator.on = safety >= 2;
            show.talkback.on = safety >= 3;
            if safety >= 4 {
                show.soundcheck.before = Some(Vec::new());
            }
            let fake = FakeLink::new(show);
            fake.push(EngineMessage::Recorder(Box::new(
                lambda_protocol::RecorderState {
                    tracks: 2,
                    recording: Some(lambda_protocol::Recording {
                        file: Some("take.wav".into()),
                        tracks: 2,
                        format: lambda_protocol::SampleFormat::Int24,
                        frames: 48_000 * 60,
                        dropped: 0,
                        levels: Vec::new(),
                    }),
                    ..lambda_protocol::RecorderState::default()
                },
            )));
            if safety >= 5 {
                fake.send_host(unprotected());
            }
            let dca = lambda_ui::edits::new_dca(&fake.show());
            let Edit::AddDca { dca: ref added, .. } = dca else {
                return vec!["a DCA edit".into()];
            };
            let id = added.id;
            let name = added.name.clone();
            let mut dca = dca.clone();
            if mode == "spill-long"
                && let Edit::AddDca {
                    dca: ref mut added, ..
                } = dca
            {
                LONG.clone_into(&mut added.name);
            }
            fake.commit(Change::Edits(vec![
                dca,
                Edit::SetMember {
                    group: GroupRef::Dca(id),
                    strip: StripRef::Channel(support::KICK),
                    member: true,
                },
            ]));
            let mut ui = Harness::new(&fake);
            ui.open(screen);
            match mode {
                "mix" | "mix-long" => ui.app.view_mut().toggle_mix(StripRef::Bus(MON)),
                "spill" | "spill-long" => ui.app.view_mut().toggle_spill(id),
                _ => {}
            }
            let mut must: Vec<String> = Vec::new();
            match mode {
                "mix" => {
                    let bus = fake.show().bus(MON).map(|bus| bus.name.clone());
                    must.extend([
                        format!("Mix · {}", bus.unwrap_or_default()),
                        "End mix".into(),
                    ]);
                }
                "spill" => must.extend([format!("Spill · {name}"), "End spill".into()]),
                // A long name may be cut; its exit is whole.
                "mix-long" => must.push("End mix".into()),
                "spill-long" => must.push("End spill".into()),
                _ => {}
            }
            let actions = [
                "Disarm",
                "Turn off",
                "Turn off",
                "Return to live",
                "Recorder",
                "Recorder",
            ];
            let count = if safety >= 5 { 6 } else { safety };
            for width in (1024..=1700).step_by(20) {
                #[allow(clippy::cast_precision_loss, reason = "a window width")]
                let width = width as f32;
                ui.size = Vec2::new(width, 844.0);
                ui.frames(2);
                let third = ui.frame(Vec::new());
                let painted = ui.frame(Vec::new());
                let place = format!("{screen:?} {width} {mode} safety {safety}");
                let bottom = ui
                    .ctx
                    .data(|data| data.get_temp::<f32>(lambda_ui::theme::widgets::top_bar_key()))
                    .unwrap_or(0.0);
                let bar =
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(width, bottom));
                let in_bar = |lines: &[Painted]| -> Vec<(String, [i32; 4])> {
                    #[allow(clippy::cast_possible_truncation, reason = "points on a screen")]
                    let key = |rect: egui::Rect| {
                        [rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(|v| v.round() as i32)
                    };
                    (lines.iter())
                        .filter(|line| line.rect.top() < bottom)
                        .map(|line| (line.text.clone(), key(line.rect)))
                        .collect()
                };
                if in_bar(&third) != in_bar(&painted) {
                    found.push(format!("{place}: the bar changes between frames 3 and 4"));
                }
                let whole = |line: &&Painted| {
                    !line.cut
                        && bar.contains_rect(line.rect)
                        && line.clip.expand(0.5).contains_rect(line.rect)
                };
                let warnings = (painted.iter())
                    .find(|line| line.text.ends_with(" warnings") || line.text == "1 warning");
                if let Some(line) = warnings.filter(|_| count > 0)
                    && !whole(&line)
                {
                    found.push(format!("{place}: {:?} is cut", line.text));
                }
                for text in &must {
                    if !(painted.iter())
                        .filter(|line| line.text == *text)
                        .any(|line| whole(&line))
                    {
                        found.push(format!("{place}: {text:?} is cut or missing"));
                    }
                }
                if warnings.is_none() || count == 0 {
                    for action in ["Disarm", "Turn off", "Return to live", "Recorder"] {
                        let want = actions[..count].iter().filter(|a| **a == action).count();
                        let have = (painted.iter())
                            .filter(|line| line.text == action && whole(line))
                            .count();
                        if have < want {
                            found.push(format!("{place}: {action:?} is cut or missing"));
                        }
                    }
                }
                let long = match mode {
                    "mix-long" => Some(format!("Mix · {LONG}")),
                    "spill-long" => Some(format!("Spill · {LONG}")),
                    _ => None,
                };
                if let Some(long) = long
                    && !(painted.iter()).any(|line| {
                        line.text == long
                            && bar.contains_rect(line.rect)
                            && line.clip.expand(0.5).contains_rect(line.rect)
                    })
                {
                    found.push(format!("{place}: {long:?} is not in the bar"));
                }
                if !(painted.iter()).any(|line| line.text.ends_with("Online") && whole(&line)) {
                    found.push(format!("{place}: the engine pill"));
                }
                if !(painted.iter()).any(|line| line.text.ends_with("0:01:00") && whole(&line)) {
                    found.push(format!("{place}: the take's time"));
                }
            }
        }
    }
    found
}

/// A host report of an engine in control of a protected pair that cannot
/// protect a player track and a take: two safety states.
fn unprotected() -> lambda_protocol::HostReport {
    use lambda_protocol::{
        ClockReport, HostReport, InputReport, ProtectSide, ProtectionLimit, RedundancyReport,
        RedundancyState,
    };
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
            state: RedundancyState::InControl,
            not_ready: Vec::new(),
            side: ProtectSide::Main,
            peer: Some(Vec::new()),
            lost: None,
            limits: vec![
                ProtectionLimit::Playback {
                    first: 1,
                    last: 2,
                    feeds: "Walk-in".into(),
                    others: 0,
                },
                ProtectionLimit::Recording(Some("take.wav".into())),
            ],
        }),
        devices: None,
        vm: None,
        preamps: Vec::new(),
        compensation: None,
        renderers: Vec::new(),
        drivers: Vec::new(),
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    }
}

/// A ganged channel on source B says "B" after its input in its source
/// row: the gang mark, in the head, does not take its room.
#[test]
fn a_ganged_channel_on_source_b_shows_b() {
    use lambda_model::{Gang, GangId, LinkSet, SourceSide};
    let mut show = demo_show();
    show.channels[0].source = SourceSide::B;
    show.gangs.push(Gang {
        id: GangId::generate(),
        name: "G1".into(),
        colour: lambda_model::Colour::default(),
        members: vec![support::KICK, VOX],
        links: LinkSet::FADER_MUTE,
        suspended: false,
    });
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    assert!(
        (painted.iter()).any(|line| line.text.ends_with(" B")
            && !line.cut
            && line.rect.left() > 120.0
            && line.rect.top() < 300.0),
        "Kick's column says B"
    );
    assert!(
        (painted.iter()).any(|line| line.text == "G1" && line.rect.top() < 300.0),
        "Kick's column has its gang mark"
    );
}

/// On a tablet a notice banner is as high as its touch-size actions: the
/// "Hide" button shows whole inside it.
#[test]
fn a_touch_banner_holds_its_actions() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1024.0, 768.0);
    ui.host.notices.push(lambda_ui::HostNotice {
        level: lambda_ui::NoticeLevel::Warn,
        title: "Network",
        message: "The secondary link is down.".to_owned(),
        actions: Vec::new(),
    });
    let painted = ui.open(Screen::Mixer);
    let title = support::harness::find(&painted, "Network").center();
    let hide = support::harness::find(&painted, "Hide").center();
    let smallest = |at: Pos2, rects: &[egui::Rect]| {
        (rects.iter().copied())
            .filter(|rect| rect.contains(at))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
    };
    // The banner is the smallest shape across the window around its title.
    let wide: Vec<egui::Rect> = (ui.shown.iter().copied())
        .filter(|rect| rect.width() > 512.0)
        .collect();
    let banner = smallest(title, &wide).expect("the banner shows");
    let button = smallest(hide, &ui.boxes).expect("the button shows");
    assert!(
        banner.expand(0.5).contains_rect(button),
        "{button:?} is inside {banner:?}"
    );
}

/// On a 1080p screen at 100 % a layer of 12 columns, Main and Cue show
/// on one page, with the processing block on every column: no page row,
/// the 12th strip and the main section in view.
#[test]
fn a_12_column_layer_fits_one_page_at_100_percent() {
    use lambda_model::{Channel, ChannelId, LayerSize, Width};
    let mut show = demo_show();
    for number in 4..=16_u128 {
        let id = ChannelId(uuid::Uuid::from_u128(0x100 + number));
        show.channels
            .push(Channel::new(id, format!("Ch {number}"), Width::Mono));
    }
    show.layers.size = LayerSize::ALL[1];
    assert_eq!(show.layers.size.columns(), 12);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    assert!(!painted.iter().any(|line| line.text.contains(" of ")));
    assert!(shows(&painted, "Kick") && shows(&painted, "Ch 12"));
    assert!(shows(&painted, "Main") && shows(&painted, "Cue A"));
    assert!(shows(&painted, "+ FX"), "the processing block shows");
}

/// On a 1080p screen at 85 % (2259 × 1271 layout pixels) a layer of 16
/// columns, Main and Cue show on one page: no page row, the 16th strip
/// and the main section in view.
#[test]
fn a_16_column_layer_fits_one_page_at_85_percent() {
    use lambda_model::{Channel, ChannelId, LayerSize, Width};
    let mut show = demo_show();
    for number in 4..=20_u128 {
        let id = ChannelId(uuid::Uuid::from_u128(0x100 + number));
        show.channels
            .push(Channel::new(id, format!("Ch {number}"), Width::Mono));
    }
    show.layers.size = LayerSize::ALL[2];
    assert_eq!(show.layers.size.columns(), 16);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1920.0, 1080.0) / 0.85;
    let painted = ui.open(Screen::Mixer);
    assert!(!painted.iter().any(|line| line.text.contains(" of 16")));
    assert!(shows(&painted, "Kick") && shows(&painted, "Ch 16"));
    assert!(shows(&painted, "Main") && shows(&painted, "Cue A"));
}
