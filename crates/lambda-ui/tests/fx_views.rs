//! Effect views on the strip page: every curve view draws for every kind
//! of its family, handles and faders send only their parameters, the
//! drawn curves are the kernel's, meters move the detector dot, and a
//! view subscribes to its meters only while it shows.

mod support;

use egui::{Event, Pos2, RawInput, Rect, Shape, Vec2};
use lambda_dsp::{FxFamily, Response};
use lambda_model::{
    Change, FxId, FxInstance, FxKind, ParamId, ParamRef, ParamSet, ParamValue, Show, StripRef,
    Width,
};
use lambda_protocol::{
    FxMeter, FxMeters, MeterFrame, MeterSupport, MeterTap, Spectrum, SpectrumTap, TapLimit,
};
use lambda_ui::screens::fx::{self, dynamics, eq};
use lambda_ui::{FakeLink, LinkState, Screen};
use support::harness::{Harness, contains};
use support::{KEYS, VOX, demo_show};

/// The FX of the tests, in Vox's first insert (mono) or Keys' (stereo).
const FX: FxId = FxId(uuid::Uuid::from_u128(0x51));

/// The meters of a PC engine.
const METERS: MeterSupport = MeterSupport {
    fx: true,
    cue_and_outputs: true,
    spectrum_taps: 4,
};

/// The demo show with `fx` in the first insert of Vox (mono) or Keys
/// (stereo).
fn show_with(fx: FxInstance) -> (Show, StripRef) {
    let mut show = demo_show();
    let strip = if fx.width == Width::Mono {
        show.channels[1].inserts[0] = Some(fx.id);
        StripRef::Channel(VOX)
    } else {
        show.channels[2].inserts[0] = Some(fx.id);
        StripRef::Channel(KEYS)
    };
    show.fx.push(fx);
    (show, strip)
}

/// A fake engine with `kind` in a first insert, and a UI with its view
/// open.
fn open(kind: FxKind, meters: Option<MeterSupport>) -> (FakeLink, Harness) {
    let (show, strip) = show_with(FxInstance::new(FX, kind, Width::Mono));
    let fake = FakeLink::new(show);
    fake.set_meters(meters);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    (fake, ui)
}

/// The parameter sets that the engine committed after the first `skip`
/// changes.
fn sets_since(fake: &FakeLink, skip: usize) -> Vec<ParamSet> {
    fake.history()
        .into_iter()
        .skip(skip)
        .filter_map(|delta| match delta.change {
            Change::Sets(sets) => Some(sets),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The FX parameters that `sets` touch.
fn touched(sets: &[ParamSet]) -> Vec<ParamId> {
    let mut params: Vec<ParamId> = sets
        .iter()
        .filter_map(|set| match set.target {
            ParamRef::Fx(fx, param) if fx == FX => Some(param),
            _ => None,
        })
        .collect();
    params.sort_unstable();
    params.dedup();
    params
}

/// The value of parameter `id` of the test FX in the engine's show.
fn engine_value(fake: &FakeLink, id: u16) -> f32 {
    let show = fake.show();
    let fx = show.fx(FX).expect("the FX");
    let desc = fx
        .kind
        .params()
        .iter()
        .find(|desc| desc.id == ParamId(id))
        .expect("a parameter");
    fx.params.value(desc)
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

/// Every shape in `shape`, out of its nested lists.
fn flatten(shape: Shape, out: &mut Vec<Shape>) {
    match shape {
        Shape::Vec(shapes) => shapes.into_iter().for_each(|shape| flatten(shape, out)),
        shape => out.push(shape),
    }
}

/// True if a filled circle of `radius` is painted within 1 px of `at`.
fn has_dot(shapes: &[Shape], at: Pos2, radius: f32) -> bool {
    shapes.iter().any(|shape| {
        matches!(shape, Shape::Circle(circle)
            if (circle.radius - radius).abs() < 0.01
                && circle.fill != egui::Color32::TRANSPARENT
                && (circle.center - at).length() < 1.0)
    })
}

/// Every kind of the EQ, graphic EQ, dynamics and multiband families draws
/// its view without a panic: at its defaults and with every parameter at
/// its lowest and highest value, mono and stereo, with no meter data and
/// with odd meter data; and as a read-only placeholder.
#[test]
fn curve_views_draw_every_kind_of_their_families() {
    let families = [
        FxFamily::Eq,
        FxFamily::GraphicEq,
        FxFamily::Dynamics,
        FxFamily::Multiband,
    ];
    let kinds: Vec<FxKind> = FxKind::KERNELS
        .into_iter()
        .filter(|kind| families.contains(&kind.family()))
        .collect();
    assert_eq!(kinds.len(), 16);
    for kind in kinds {
        for width in [Width::Mono, Width::Stereo] {
            for end in [None, Some(false), Some(true)] {
                let mut instance = FxInstance::new(FX, kind, width);
                if let Some(high) = end {
                    for desc in kind.params() {
                        let value = if high { desc.max } else { desc.min };
                        instance.params.0.insert(desc.id, value);
                    }
                }
                let (show, strip) = show_with(instance);
                let fake = FakeLink::new(show);
                fake.set_meters(Some(METERS));
                let mut ui = Harness::new(&fake);
                ui.frames(3);
                let view = ui.app.view_mut();
                view.select(strip);
                view.insert = Some(0);
                let painted = ui.open(Screen::Strip);
                assert!(contains(&painted, "Bypass"), "{kind:?} {width:?} {end:?}");
                // Odd values from the engine draw too.
                fake.send_meters(MeterFrame {
                    fx: vec![FxMeters {
                        fx: FX,
                        input: vec![f32::NEG_INFINITY, 3.0],
                        output: vec![f32::NAN],
                        values: (1..=4)
                            .map(|id| FxMeter {
                                id,
                                value: if id % 2 == 0 { f32::NAN } else { -1e9 },
                            })
                            .collect(),
                        plugin: None,
                    }],
                    spectrum: Some(Spectrum {
                        tap: SpectrumTap::Strip(strip, MeterTap::PreFader),
                        bands: vec![f32::NEG_INFINITY; 61],
                        refused: None,
                    }),
                    ..MeterFrame::default()
                });
                ui.frames(2);
            }
        }
        // A placeholder: the engine does not run the kind.
        let (show, strip) = show_with(FxInstance::new(FX, kind, Width::Mono));
        let fake = FakeLink::new(show);
        let others: Vec<FxKind> = FxKind::ALL.into_iter().filter(|k| *k != kind).collect();
        fake.set_fx(&others);
        let mut ui = Harness::new(&fake);
        ui.frames(3);
        let view = ui.app.view_mut();
        view.select(strip);
        view.insert = Some(0);
        let painted = ui.open(Screen::Strip);
        assert!(contains(&painted, "Not running"), "{kind:?}");
        let before = fake.history().len();
        ui.click_text("Bypass");
        assert!(
            sets_since(&fake, before).is_empty(),
            "{kind:?}: a placeholder is read-only"
        );
    }
}

/// A drag on band 2's handle of a 4-band EQ sends only band 2's frequency
/// and gain: across raises the frequency, up the gain. The wheel over the
/// handle sets its Q alone. The view's cached
/// curves are the kernel's response at the show's values.
#[test]
fn an_eq_handle_drags_its_band_and_the_curve_is_the_kernels() {
    let (fake, mut ui) = open(FxKind::Eq4, None);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the EQ graph");
    let curves = eq::drawn_curves(&ui.ctx, FX).expect("the curves");
    let handle = graph.point(curves.band_hz[1], 0.0);
    let before = fake.history().len();
    ui.drag(handle, handle + Vec2::new(60.0, -40.0), 6, false);
    ui.frames(2);
    let params = touched(&sets_since(&fake, before));
    assert_eq!(
        params,
        [ParamId(34), ParamId(35)],
        "band 2 frequency and gain"
    );
    assert!(
        engine_value(&fake, 34) > 480.0,
        "across raises the frequency"
    );
    assert!(engine_value(&fake, 35) > 1.0, "up raises the gain");

    let curves = eq::drawn_curves(&ui.ctx, FX).expect("the curves");
    let handle = graph.point(curves.band_hz[1], engine_value(&fake, 35));
    let before = fake.history().len();
    ui.frame(vec![Event::PointerMoved(handle)]);
    ui.frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, 60.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    }]);
    ui.frames(20);
    assert_eq!(touched(&sets_since(&fake, before)), [ParamId(36)], "the Q");
    assert!(engine_value(&fake, 36) > 0.8, "the wheel up raises the Q");

    let show = fake.show();
    let fx = show.fx(FX).expect("the EQ");
    let values = fx
        .kind
        .params()
        .iter()
        .map(|desc| (desc.id, fx.params.value(desc)));
    let response = Response::new(fx.kind, values, show.rate).expect("a response");
    let curves = eq::drawn_curves(&ui.ctx, FX).expect("the curves");
    for (index, db) in curves.whole.iter().enumerate() {
        let expected = response.db(eq::point_hz(index));
        assert!(
            (db - expected).abs() < 1e-4,
            "point {index}: {db} against {expected}"
        );
    }
    for (band, points) in curves.bands.iter().enumerate() {
        let expected = response.band_db(band, eq::point_hz(80)).expect("a band");
        assert!((points[80] - expected).abs() < 1e-4, "band {band}");
    }
}

/// A drag across the threshold handle of a compressor sends only the
/// threshold. The detector dot sits on the curve at the detector level
/// that the engine sends, and follows it.
#[test]
fn a_compressor_threshold_drags_and_the_detector_dot_follows_the_meter() {
    let (fake, mut ui) = open(FxKind::Compressor, Some(METERS));
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the transfer graph");
    let curve = dynamics::drawn_transfer(&ui.ctx, FX, 0).expect("the curve");
    let handle = graph.point(-18.0, curve.at(-18.0));
    let before = fake.history().len();
    ui.drag(handle, handle + Vec2::new(40.0, 0.0), 5, false);
    ui.frames(2);
    assert_eq!(touched(&sets_since(&fake, before)), [ParamId(1)]);
    assert!(
        engine_value(&fake, 1) > -18.0,
        "across raises the threshold"
    );

    let curve = dynamics::drawn_transfer(&ui.ctx, FX, 0).expect("the curve");
    for level in [-30.0, -6.0] {
        fake.send_meters(MeterFrame {
            fx: vec![FxMeters {
                fx: FX,
                input: vec![level],
                output: vec![level],
                values: vec![FxMeter {
                    id: 1,
                    value: level,
                }],
                plugin: None,
            }],
            ..MeterFrame::default()
        });
        let shapes = frame_shapes(&mut ui);
        let at = graph.point(level, curve.at(level));
        assert!(
            has_dot(&shapes, at, dynamics::DOT),
            "no dot at {level} dBFS"
        );
        let painted = ui.frames(1);
        assert!(
            contains(&painted, &format!("{level:.1} dB")),
            "the detector row"
        );
    }
}

/// The limiter opens the dynamics view through its family: the drawn
/// curve is the kernel's transfer law (flat at the ceiling), and the
/// detector dot sits on it. It is not an FX return effect.
#[test]
fn the_limiter_opens_the_dynamics_view_with_its_curve() {
    let (fake, mut ui) = open(FxKind::Limiter, Some(METERS));
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the transfer graph");
    let curve = dynamics::drawn_transfer(&ui.ctx, FX, 0).expect("the curve");
    let transfer = lambda_dsp::Transfer::new(FxKind::Limiter, [], lambda_dsp::SampleRate::Hz48000)
        .expect("a transfer law");
    for (index, db) in curve.output.iter().enumerate() {
        let expected = transfer
            .output_db(0, dynamics::point_db(index))
            .expect("one band");
        assert!(
            (db - expected).abs() < 1e-4,
            "point {index}: {db} against {expected}"
        );
    }
    assert!(
        (curve.at(0.0) + 1.0).abs() < 1e-4,
        "flat at the -1 dBFS ceiling"
    );
    fake.send_meters(MeterFrame {
        fx: vec![FxMeters {
            fx: FX,
            input: vec![-6.0],
            output: vec![-6.0],
            values: vec![FxMeter { id: 1, value: -6.0 }],
            plugin: None,
        }],
        ..MeterFrame::default()
    });
    let shapes = frame_shapes(&mut ui);
    let at = graph.point(-6.0, curve.at(-6.0));
    assert!(has_dot(&shapes, at, dynamics::DOT), "the detector dot");
    assert!(!lambda_ui::edits::return_effects(|_| true).contains(&FxKind::Limiter));
}

/// A graphic EQ fader sends its band's gain alone. Flat asks first, then
/// sets every band to 0 dB in one request.
#[test]
fn a_graphic_eq_fader_sets_its_band_and_flat_asks_first() {
    let (fake, mut ui) = open(FxKind::GraphicEq, None);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the fader bank");
    let curves = eq::drawn_curves(&ui.ctx, FX).expect("the curves");
    // Band 18 is 1 kHz; its thumb is at 0 dB.
    let thumb = graph.point(curves.band_hz[17], 0.0);
    let before = fake.history().len();
    ui.drag(thumb, thumb + Vec2::new(0.0, -50.0), 5, false);
    ui.frames(2);
    assert_eq!(touched(&sets_since(&fake, before)), [ParamId(18)]);
    assert!(engine_value(&fake, 18) > 1.0, "up raises the gain");

    let before = fake.history().len();
    let painted = ui.click_text("Flat");
    assert!(
        sets_since(&fake, before).is_empty(),
        "one click sets nothing"
    );
    assert!(contains(&painted, "Confirm flat"));
    ui.click_text("Confirm flat: all bands to 0 dB");
    let sets = sets_since(&fake, before);
    assert_eq!(touched(&sets).len(), 31, "every band");
    assert!(sets.iter().all(|set| set.value == ParamValue::Number(0.0)));
    assert!((1..=31).all(|id| engine_value(&fake, id) == 0.0));
}

/// A drag on a multiband crossover sends only that crossover's frequency.
#[test]
fn a_multiband_crossover_drags_its_frequency() {
    let (fake, mut ui) = open(FxKind::Multiband, None);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the band map");
    let handle = Pos2::new(graph.point(1_000.0, 0.0).x, graph.rect.center().y);
    let before = fake.history().len();
    ui.drag(handle, handle + Vec2::new(50.0, 0.0), 5, false);
    ui.frames(2);
    assert_eq!(touched(&sets_since(&fake, before)), [ParamId(2)]);
    assert!(engine_value(&fake, 2) > 1_000.0);
}

/// An open view subscribes to its instance's detail meters, and an EQ to
/// the spectrum of its strip after the inserts; also after the link comes
/// back. Closing the view stops both. A refused tap shows as a word. An
/// engine without the meters gets asked for neither.
#[test]
fn a_view_subscribes_to_its_meters_while_it_shows() {
    let (fake, mut ui) = open(FxKind::Eq4, Some(METERS));
    let tap = SpectrumTap::Strip(StripRef::Channel(VOX), MeterTap::PreFader);
    let subscription = fake.subscription().expect("subscribed");
    assert_eq!(subscription.fx, [FX]);
    assert_eq!(subscription.spectrum, Some(tap));

    fake.send_meters(MeterFrame {
        spectrum: Some(Spectrum {
            tap,
            bands: Vec::new(),
            refused: Some(TapLimit {
                needed: 5,
                available: 4,
            }),
        }),
        ..MeterFrame::default()
    });
    assert!(contains(&ui.frames(2), "Analyser busy"));

    fake.set_state(LinkState::Disconnected);
    ui.frames(2);
    fake.set_state(LinkState::Connected);
    ui.frames(4);
    let subscription = fake.subscription().expect("subscribed again");
    assert_eq!(subscription.fx, [FX], "after the link comes back");

    ui.open(Screen::Mixer);
    let subscription = fake.subscription().expect("subscribed");
    assert!(subscription.fx.is_empty() && subscription.spectrum.is_none());

    let (fake, _ui) = open(FxKind::Compressor, Some(METERS));
    let subscription = fake.subscription().expect("subscribed");
    assert_eq!(subscription.fx, [FX]);
    assert_eq!(subscription.spectrum, None, "no analyser for dynamics");

    let (fake, ui) = open(FxKind::Eq4, None);
    let subscription = fake.subscription().expect("subscribed");
    assert!(subscription.fx.is_empty() && subscription.spectrum.is_none());
    assert!(fx::drawn_graph(&ui.ctx, FX, 0).is_some(), "the view works");
}

/// The centre of the painted `text` below the key picker's title.
fn in_key_card(painted: &[support::harness::Painted], text: &str) -> Pos2 {
    let title = support::harness::find(painted, "Key from");
    painted
        .iter()
        .filter(|line| line.text == text && line.rect.top() > title.bottom())
        .map(|line| line.rect.center())
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or_else(|| panic!("no {text:?} in the key picker"))
}

/// The Key row of a compressor: the source in words, the picker (a strip,
/// then a tap) sends `SetKey`, a key that makes a loop shows the reason
/// of the refusal, and Listen asks the engine while the view shows.
#[test]
fn the_key_row_picks_a_source_shows_refusals_and_listens() {
    use lambda_model::{DirectTap, Edit, KeySource};
    use support::KICK;
    use support::harness::{last_edits, shows};

    let (fake, mut ui) = open(FxKind::Compressor, Some(METERS));
    let painted = ui.frames(2);
    assert!(shows(&painted, "Key") && shows(&painted, "Self"));

    // The own strip offers only its pre-insert tap: the others come after
    // the instance.
    let painted = ui.click_text("Self");
    ui.click(in_key_card(&painted, "Vox"));
    let painted = ui.frames(2);
    in_key_card(&painted, "Pre-insert");
    let title = support::harness::find(&painted, "Key from");
    assert!(
        !(painted.iter()).any(|line| line.text == "Pre-fader" && line.rect.top() > title.bottom()),
        "no pre-fader tap of the own strip"
    );
    ui.click(in_key_card(&painted, "Back"));
    let painted = ui.frames(2);
    ui.click(in_key_card(&painted, "Kick"));
    let painted = ui.frames(2);
    for tap in ["Pre-insert", "Post-fader"] {
        in_key_card(&painted, tap);
    }
    ui.click(in_key_card(&painted, "Pre-fader"));
    let painted = ui.frames(4);
    let kick = Some(KeySource {
        strip: StripRef::Channel(KICK),
        tap: DirectTap::PreFader,
    });
    assert_eq!(last_edits(&fake), [Edit::SetKey { fx: FX, key: kick }]);
    assert_eq!(fake.show().fx(FX).expect("the FX").key, kick);
    assert!(shows(&painted, "Kick · Pre-fader"), "the source in words");

    // Vox sends to Main, so its compressor cannot key from Main.
    let painted = ui.click_text("Kick · Pre-fader");
    ui.click(in_key_card(&painted, "Main"));
    let painted = ui.frames(2);
    ui.click(in_key_card(&painted, "Pre-fader"));
    let painted = ui.frames(4);
    assert!(
        contains(&painted, "makes a loop"),
        "the refusal shows its reason"
    );
    assert_eq!(fake.show().fx(FX).expect("the FX").key, kick);

    let before = fake.subscription().expect("subscribed");
    assert_eq!(before.listen, None);
    ui.click_text("Listen");
    ui.frames(2);
    assert_eq!(fake.subscription().expect("subscribed").listen, Some(FX));
    ui.open(Screen::Mixer);
    assert_eq!(
        fake.subscription().expect("subscribed").listen,
        None,
        "listen ends with the view"
    );
}

/// The limiter's view has the Detect choice (Sample by default), and the
/// detected peak reads `Detected peak` in sample mode and `True peak` in
/// true-peak mode.
#[test]
fn the_limiter_view_has_the_detect_choice_and_its_reading() {
    let (fake, mut ui) = open(FxKind::Limiter, Some(METERS));
    let painted = ui.frames(2);
    assert!(contains(&painted, "Detect"), "the Detect choice");
    assert!(contains(&painted, "Sample"), "Sample by default");
    let meters = || MeterFrame {
        fx: vec![FxMeters {
            fx: FX,
            input: vec![-6.0],
            output: vec![-6.0],
            values: vec![
                FxMeter { id: 1, value: -6.0 },
                FxMeter { id: 2, value: -2.5 },
            ],
            plugin: None,
        }],
        ..MeterFrame::default()
    };
    fake.send_meters(meters());
    let painted = ui.frames(2);
    assert!(contains(&painted, "Detected peak") && contains(&painted, "-2.5 dB"));
    fake.commit(Change::Sets(vec![ParamSet {
        target: ParamRef::Fx(FX, ParamId(4)),
        value: ParamValue::Number(1.0),
        ramp: None,
    }]));
    fake.send_meters(meters());
    let painted = ui.frames(2);
    assert!(
        contains(&painted, "True peak"),
        "the reading in true-peak mode"
    );
}

/// On a 1024 x 768 touch screen the strip page gives an open effect the
/// room of the sends: the selected EQ band's Shape, Frequency, Gain and Q,
/// and the compressor's Threshold, Ratio, Attack, Release and gain
/// reduction, show without a scroll.
#[test]
fn a_touch_tablet_shows_an_effects_main_controls_without_a_scroll() {
    let cases: [(FxKind, &[&str]); 2] = [
        (FxKind::Eq4, &["Shape", "Frequency", "Gain", "Q"]),
        (
            FxKind::Compressor,
            &["Threshold", "Ratio", "Attack", "Release", "Gain reduction"],
        ),
    ];
    for (kind, words) in cases {
        let (show, strip) = show_with(FxInstance::new(FX, kind, Width::Mono));
        let fake = FakeLink::new(show);
        fake.set_meters(Some(METERS));
        let mut ui = Harness::new(&fake);
        ui.app.view_mut().touch = lambda_ui::TouchMode::On;
        ui.size = Vec2::new(1024.0, 768.0);
        ui.frames(4);
        let view = ui.app.view_mut();
        view.select(strip);
        view.insert = Some(0);
        ui.open(Screen::Strip);
        let painted = ui.frames(3);
        for word in words {
            let whole = (painted.iter()).any(|line| {
                line.text == *word && line.shown && !line.cut && line.rect.bottom() < 768.0
            });
            assert!(whole, "{kind:?}: {word} is in view");
        }
    }
}

/// Finding U8 (round 7): on a 1280 x 800 mouse screen the selected EQ
/// band's Frequency, Gain and Q sit beside the graph and its band tabs, not
/// below them, so a page with banners above still shows them without a
/// scroll.
#[test]
fn a_short_mouse_window_puts_the_eq_band_beside_the_graph() {
    let (show, strip) = show_with(FxInstance::new(FX, FxKind::Eq4, Width::Mono));
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1280.0, 800.0);
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    let painted = ui.frames(3);
    let tabs = (painted.iter())
        .find(|line| line.text == "Band 1" && line.shown)
        .expect("the band tabs show");
    for word in ["Frequency", "Gain", "Q"] {
        let beside = (painted.iter()).any(|line| {
            line.text == word
                && line.shown
                && line.rect.top() < tabs.rect.bottom()
                && line.rect.left() > tabs.rect.right()
        });
        assert!(beside, "{word} is beside the band tabs");
    }
}

/// Finding P1 (round 8): on a 1280 x 800 mouse screen a dynamics view
/// follows the rule of the EQ: the compressor's Threshold, Ratio, Attack
/// and Release sit beside the curve and its gain reduction, not below.
#[test]
fn a_short_mouse_window_puts_the_dynamics_controls_beside_the_curve() {
    let (show, strip) = show_with(FxInstance::new(FX, FxKind::Compressor, Width::Mono));
    let fake = FakeLink::new(show);
    fake.set_meters(Some(METERS));
    let mut ui = Harness::new(&fake);
    ui.size = Vec2::new(1280.0, 800.0);
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    let painted = ui.frames(3);
    let reduction = (painted.iter())
        .find(|line| line.text == "Gain reduction" && line.shown)
        .expect("the gain reduction shows");
    for word in ["Threshold", "Ratio", "Attack", "Release"] {
        let beside = (painted.iter()).any(|line| {
            line.text == word
                && line.shown
                && line.rect.top() < reduction.rect.top()
                && line.rect.left() > reduction.rect.right()
        });
        assert!(beside, "{word} is beside the curve");
    }
}
