//! Meters: the Meters screen draws every strip, also for a large show; its
//! tap choice picks the level; the clip latch shows on the mixer column,
//! the name bar and the Meters screen, for strips off the shown layer
//! too, and clears; the cue column and the Patch output rows meter; and
//! the UI subscribes to every strip, and to the cue and output meters only
//! when the engine sends them.

mod support;

use egui::{Pos2, RawInput, Rect, Shape, Vec2};
use lambda_model::{
    Channel, ChannelId, IoChannel, OutputPatch, OutputSource, Show, Strip, StripRef, Width,
};
use lambda_protocol::{MeterFrame, MeterSupport, StripMeters};
use lambda_ui::theme::Token;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, find, shows};
use support::{KICK, MAIN, VERB, VOX, demo_show};
use uuid::Uuid;

/// The meters of a PC engine.
const METERS: MeterSupport = MeterSupport {
    fx: true,
    cue_and_outputs: true,
    spectrum_taps: 4,
};

/// A UI on `show` with `meters` in the capabilities, settled on the mixer.
fn start(show: Show, meters: Option<MeterSupport>) -> (FakeLink, Harness) {
    let fake = FakeLink::new(show);
    fake.set_meters(meters);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    (fake, ui)
}

/// One strip's meters: `input` at the input tap, `post` at the pre-fader
/// and post-fader taps, mono.
fn strip(strip: StripRef, input: f32, post: f32) -> StripMeters {
    StripMeters {
        strip,
        input: vec![input],
        pre_fader: vec![post],
        post_fader: vec![post],
        reduction: Vec::new(),
        automix: None,
        automix_open: false,
    }
}

/// Runs one frame as the harness does, and returns every shape it painted.
fn frame_shapes(ui: &mut Harness) -> Vec<Shape> {
    ui.time += 1.0 / 60.0;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 920.0))),
        time: Some(ui.time),
        ..RawInput::default()
    };
    let host = ui.host.clone();
    let output = ui.ctx.run_ui(input, |egui_ui| {
        ui.app.frame_with_host(egui_ui, &host);
    });
    let mut shapes = Vec::new();
    for clipped in output.shapes {
        flatten(clipped.shape, &mut shapes);
    }
    shapes
}

fn flatten(shape: Shape, out: &mut Vec<Shape>) {
    match shape {
        Shape::Vec(shapes) => shapes.into_iter().for_each(|shape| flatten(shape, out)),
        shape => out.push(shape),
    }
}

/// The lit meter segments (2 px tall, in the text colour) inside `area`.
fn lit_segments(shapes: &[Shape], area: Rect) -> usize {
    shapes
        .iter()
        .filter(|shape| {
            matches!(shape, Shape::Rect(rect)
                if (rect.rect.height() - 2.0).abs() < 0.01
                    && rect.fill == Token::Text.color()
                    && area.contains_rect(rect.rect))
        })
        .count()
}

/// The area of the meter cell over the painted `name` on the Meters
/// screen.
fn cell_over(painted: &[Painted], name: &str) -> Rect {
    let name = find(painted, name);
    Rect::from_min_max(
        Pos2::new(name.center().x - 24.0, name.top() - 170.0),
        Pos2::new(name.center().x + 24.0, name.top()),
    )
}

fn count(painted: &[Painted], text: &str) -> usize {
    painted.iter().filter(|line| line.text == text).count()
}

/// The Meters screen has a cell with the number and name of every channel
/// and bus, in sections; Outputs and Cue only with an engine that sends
/// them. A 128-channel show draws, and only the cells in view paint text.
/// A show with no strips says there is nothing to meter.
#[test]
fn meters_screen_draws_every_strip() {
    let show = demo_show();
    let (_fake, mut ui) = start(show.clone(), None);
    let painted = ui.open(Screen::Meters);
    for title in ["Channels", "Buses"] {
        assert!(shows(&painted, title), "{title}");
    }
    for strip in show.strips() {
        assert!(count(&painted, strip.name()) >= 1, "{}", strip.name());
    }
    for label in ["01", "02", "03", "M1", "B1", "B2"] {
        assert!(shows(&painted, label), "{label}");
    }
    // The name bar's cue tile names this screen's cue bus.
    assert!(!shows(&painted, "Outputs") && count(&painted, "Cue") == 0);
    assert_eq!(count(&painted, "Cue A"), 1, "the tile");
    let (_fake, mut ui) = start(show.clone(), Some(METERS));
    let painted = ui.open(Screen::Meters);
    assert_eq!(count(&painted, "Cue"), 2, "the section and its cell");

    let mut large = demo_show();
    large.channels = (0..128)
        .map(|index| {
            let id = ChannelId(Uuid::from_u128(0x1000 + index));
            Channel::new(id, format!("Ch {index}"), Width::Mono)
        })
        .collect();
    let (_fake, mut ui) = start(large, Some(METERS));
    let painted = ui.open(Screen::Meters);
    assert!(shows(&painted, "Ch 0"));
    // Above the name bar, whose tiles name the strips of the shown layer.
    let names = painted
        .iter()
        .filter(|line| line.text.starts_with("Ch ") && line.rect.bottom() < 850.0)
        .count();
    assert!(
        names < 128,
        "{names} names: the cells out of view paint none"
    );
    assert!(painted.len() < 400, "{} texts", painted.len());

    let mut empty = demo_show();
    empty.channels.clear();
    empty.buses.clear();
    empty.fx.clear();
    let (_fake, mut ui) = start(empty, None);
    let painted = ui.open(Screen::Meters);
    assert!(shows(
        &painted,
        "Nothing to meter: the show has no channels and no buses."
    ));
}

/// The tap choice picks the level that a strip's meter reads: post fader
/// by default, then the input.
#[test]
fn tap_choice_changes_the_level() {
    let (fake, mut ui) = start(demo_show(), None);
    let painted = ui.open(Screen::Meters);
    let vox = cell_over(&painted, "Vox");
    fake.send_meters(MeterFrame {
        strips: vec![strip(StripRef::Channel(VOX), -6.0, f32::NEG_INFINITY)],
        ..MeterFrame::default()
    });
    assert_eq!(lit_segments(&frame_shapes(&mut ui), vox), 0, "post fader");
    ui.click_text("Input");
    assert!(lit_segments(&frame_shapes(&mut ui), vox) > 10, "input");
}

/// A click on a strip's meter selects the strip; a double-click opens its
/// strip page.
#[test]
fn a_meter_selects_and_opens_its_strip() {
    let (_fake, mut ui) = start(demo_show(), None);
    let painted = ui.open(Screen::Meters);
    let vox = cell_over(&painted, "Vox").center();
    ui.click(vox);
    // Past the double-click time, so the next click starts anew.
    ui.frames(30);
    assert_eq!(ui.app.view_mut().selected, Some(StripRef::Channel(VOX)));
    assert_eq!(ui.app.view_mut().screen, Screen::Meters);
    ui.click(vox);
    ui.click(vox);
    ui.frames(1);
    assert_eq!(ui.app.view_mut().screen, Screen::Strip);
}

/// A peak at full scale latches "Clip" on the mixer column, the name bar
/// tile and the Meters screen. It stays after the level falls. A click on
/// it clears that strip; "Clear clips" clears all. A strip that is not on
/// the shown layer latches too.
#[test]
fn clip_latches_until_cleared() {
    let mut show = demo_show();
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(MAIN),
        output: IoChannel(0),
        group: None,
    });
    let (fake, mut ui) = start(show, Some(METERS));
    ui.open(Screen::Mixer);
    fake.send_meters(MeterFrame {
        strips: vec![strip(StripRef::Channel(KICK), -10.0, 0.0)],
        ..MeterFrame::default()
    });
    // The level falls for longer than the hold; the latch stays.
    let painted = ui.frames(120);
    assert_eq!(count(&painted, "Clip"), 2, "the column and the tile");
    let painted = ui.open(Screen::Meters);
    assert_eq!(count(&painted, "Clip"), 2, "the Meters screen and the tile");
    let painted = ui.click_text("Clip");
    assert_eq!(count(&painted, "Clip"), 0, "a click clears the strip");

    // Verb is on layer B; the mixer shows layer A.
    ui.open(Screen::Mixer);
    fake.send_meters(MeterFrame {
        strips: vec![
            strip(StripRef::Channel(KICK), 0.5, -20.0),
            strip(StripRef::Bus(VERB), -20.0, -0.1),
        ],
        cue: vec![-0.05, -40.0],
        outputs: vec![-30.0, 0.0],
        ..MeterFrame::default()
    });
    let painted = ui.frames(2);
    assert_eq!(
        count(&painted, "Clip"),
        3,
        "Kick's column and tile, the cue"
    );
    let painted = ui.open(Screen::Meters);
    // Kick, Verb, the cue, Out 2 (Main's right side), Kick's tile.
    assert_eq!(
        count(&painted, "Clip"),
        5,
        "every latch on the Meters screen"
    );
    let painted = ui.click_text("Clear clips");
    assert_eq!(count(&painted, "Clip"), 0, "Clear clips clears all");
}

/// The cue column meters the cue bus beside its level, when the engine
/// sends the cue meter.
#[test]
fn cue_column_shows_the_cue_meter() {
    for (meters, lit) in [(Some(METERS), true), (None, false)] {
        let (fake, mut ui) = start(demo_show(), meters);
        let painted = ui.open(Screen::Mixer);
        let clear = find(&painted, "Clear solo");
        let column = Rect::from_min_max(
            Pos2::new(clear.center().x - 56.0, clear.bottom()),
            Pos2::new(clear.center().x + 56.0, 920.0),
        );
        fake.send_meters(MeterFrame {
            cue: vec![-6.0, -6.0],
            ..MeterFrame::default()
        });
        ui.frames(1);
        let segments = lit_segments(&frame_shapes(&mut ui), column);
        assert_eq!(segments > 10, lit, "{meters:?}: {segments} lit");
    }
}

/// A patched output's row on the Patch list meters the channels that leave
/// the engine, when the engine sends the output meters.
#[test]
fn output_row_shows_its_meter() {
    for (meters, lit) in [(Some(METERS), true), (None, false)] {
        let mut show = demo_show();
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(MAIN),
            output: IoChannel(2),
            group: None,
        });
        let (fake, mut ui) = start(show, meters);
        let painted = ui.open(Screen::Patch);
        let out = find(&painted, "Out 3–4");
        let row = Rect::from_min_max(
            Pos2::new(out.right(), out.center().y - 12.0),
            Pos2::new(out.right() + 140.0, out.center().y + 12.0),
        );
        fake.send_meters(MeterFrame {
            outputs: vec![f32::NEG_INFINITY, f32::NEG_INFINITY, -1.0, -1.0],
            ..MeterFrame::default()
        });
        ui.frames(1);
        let segments = lit_segments(&frame_shapes(&mut ui), row);
        assert_eq!(segments > 4, lit, "{meters:?}: {segments} lit");
    }
}

/// The UI subscribes to every strip of the show on every screen, and to
/// the cue and output meters only when the engine sends them.
#[test]
fn subscription_holds_every_strip_and_the_offered_meters() {
    for meters in [None, Some(METERS)] {
        let show = demo_show();
        let (fake, mut ui) = start(show.clone(), meters);
        let mut every: Vec<StripRef> = show.strips().map(Strip::strip_ref).collect();
        every.sort_unstable();
        for screen in [Screen::Mixer, Screen::Meters, Screen::Patch] {
            ui.open(screen);
            let subscription = fake.subscription().expect("subscribed");
            assert_eq!(subscription.meters, every, "{screen:?}");
            let offered = meters.is_some();
            assert_eq!(subscription.cue, offered, "{screen:?} {meters:?}");
            assert_eq!(subscription.outputs, offered, "{screen:?} {meters:?}");
        }
    }
}
