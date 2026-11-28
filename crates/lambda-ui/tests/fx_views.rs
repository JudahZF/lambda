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
    FxMeter, FxMeters, FxSide, MeterFrame, MeterSupport, Spectrum, SpectrumTap, TapLimit,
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
    assert_eq!(kinds.len(), 17);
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
                    spectra: [FxSide::Input, FxSide::Output]
                        .map(|side| Spectrum {
                            tap: SpectrumTap::Fx(FX, side),
                            bands: vec![f32::NEG_INFINITY; 61],
                            refused: None,
                        })
                        .into(),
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
/// the spectra into its insert and out of it; also after the link comes
/// back. Closing the view stops both, and so does the Analyser switch for
/// the spectra. A refused tap shows as a word. An engine without the
/// meters gets asked for neither.
#[test]
fn a_view_subscribes_to_its_meters_while_it_shows() {
    let (fake, mut ui) = open(FxKind::Eq4, Some(METERS));
    let taps = [FxSide::Input, FxSide::Output].map(|side| SpectrumTap::Fx(FX, side));
    let subscription = fake.subscription().expect("subscribed");
    assert_eq!(subscription.fx, [FX]);
    assert_eq!(subscription.spectra, taps);

    fake.send_meters(MeterFrame {
        spectra: vec![Spectrum {
            tap: taps[0],
            bands: Vec::new(),
            refused: Some(TapLimit {
                needed: 5,
                available: 4,
            }),
        }],
        ..MeterFrame::default()
    });
    assert!(contains(&ui.frames(2), "Analyser busy"));

    ui.click_text("Analyser");
    ui.frames(2);
    let subscription = fake.subscription().expect("subscribed");
    assert!(subscription.spectra.is_empty(), "the analyser is off");
    ui.click_text("Analyser");
    ui.frames(2);

    fake.set_state(LinkState::Disconnected);
    ui.frames(2);
    fake.set_state(LinkState::Connected);
    ui.frames(4);
    let subscription = fake.subscription().expect("subscribed again");
    assert_eq!(subscription.fx, [FX], "after the link comes back");

    ui.open(Screen::Mixer);
    let subscription = fake.subscription().expect("subscribed");
    assert!(subscription.fx.is_empty() && subscription.spectra.is_empty());

    let (fake, _ui) = open(FxKind::Compressor, Some(METERS));
    let subscription = fake.subscription().expect("subscribed");
    assert_eq!(subscription.fx, [FX]);
    assert!(subscription.spectra.is_empty(), "no analyser for dynamics");

    let (fake, ui) = open(FxKind::Eq4, None);
    let subscription = fake.subscription().expect("subscribed");
    assert!(subscription.fx.is_empty() && subscription.spectra.is_empty());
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

/// On a 1024 x 768 touch screen an open effect's main controls show whole
/// with their names, in the window, without a scroll: every EQ band's
/// Frequency, Gain and Q (one block per band), and the compressor's
/// Threshold, Ratio, Attack, Release and gain reduction meter (`GR`).
#[test]
fn a_touch_tablet_shows_an_effects_main_controls_without_a_scroll() {
    let cases: [(FxKind, &[&str], usize); 2] = [
        (FxKind::Eq4, &["Frequency", "Gain", "Q"], 4),
        (
            FxKind::Compressor,
            &["Threshold", "Ratio", "Attack", "Release", "GR"],
            1,
        ),
    ];
    for (kind, words, count) in cases {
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
            let whole = (painted.iter())
                .filter(|line| {
                    line.text == *word && line.shown && !line.cut && line.rect.bottom() < 768.0
                })
                .count();
            assert!(
                whole >= count,
                "{kind:?}: {word} is in view {count} times: {whole}"
            );
        }
    }
}

/// The display is the editor, in a console's PEQ layout: on a 1280 x 800
/// mouse screen the EQ's graph is the largest thing of its view, and under
/// it one block per band (`Band 1` to `Band 4`) shows whole with its
/// Frequency, Gain and Q, in the window. No band choice is needed.
#[test]
fn a_short_mouse_window_shows_the_eq_graph_and_a_block_per_band() {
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
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the EQ graph").rect;
    assert!(graph.width() > 500.0, "the graph is wide: {graph:?}");
    let under = |word: &str| {
        (painted.iter())
            .filter(|line| {
                line.text == word
                    && line.shown
                    && !line.cut
                    && line.rect.top() > graph.bottom()
                    && line.rect.bottom() < 800.0
                    && line.rect.left() >= graph.left()
                    // The meter column is at the graph's right; the name
                    // bar's tiles (`Q` of the cue) are farther.
                    && line.rect.right() <= graph.right() + 120.0
            })
            .count()
    };
    for band in 1..=4 {
        assert_eq!(under(&format!("Band {band}")), 1, "Band {band}'s block");
    }
    for word in ["Frequency", "Gain", "Q"] {
        assert_eq!(under(word), 4, "{word} of every band is under the graph");
    }
    assert!(
        !painted.iter().any(|line| line.text == "Band"),
        "no band choice"
    );
}

/// On a 1280 x 800 mouse screen a dynamics view has its live part on top
/// (the transfer curve, and the history of its levels in its own strip
/// with its legend out of the plot) and its blocks under it, whole and in
/// the window: the compressor's Threshold, Ratio, Attack and Release.
#[test]
fn a_short_mouse_window_shows_the_dynamics_curve_history_and_blocks() {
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
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the curve").rect;
    assert!(graph.height() > 200.0, "the curve is large: {graph:?}");
    let legend = (painted.iter())
        .find(|line| line.text.starts_with("Last 5 s") && line.shown)
        .expect("the history's legend");
    assert!(
        legend.rect.left() > graph.right(),
        "the history is beside the curve"
    );
    for word in ["Threshold", "Ratio", "Attack", "Release"] {
        let under = (painted.iter()).any(|line| {
            line.text == word
                && line.shown
                && !line.cut
                && line.rect.top() > graph.bottom()
                && line.rect.bottom() < 800.0
        });
        assert!(under, "{word} is under the curve, in the window");
    }
}

/// A drag of an EQ band's node sends the band's frequency and gain
/// together, one request a frame: the engine never has one without the
/// other, and a drag does not flood the link.
#[test]
fn an_eq_node_drag_sends_frequency_and_gain_in_one_request_a_frame() {
    let (fake, mut ui) = open(FxKind::Eq4, None);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the EQ graph");
    let curves = eq::drawn_curves(&ui.ctx, FX).expect("the curves");
    let node = graph.point(curves.band_hz[1], 0.0);
    let before = fake.history().len();
    let steps = 6;
    ui.drag(node, node + Vec2::new(60.0, -40.0), steps, false);
    ui.frames(2);
    let requests: Vec<Vec<ParamId>> = (fake.history().into_iter().skip(before))
        .filter_map(|delta| match delta.change {
            Change::Sets(sets) => Some(touched(&sets)),
            _ => None,
        })
        .collect();
    assert!(!requests.is_empty(), "the drag sends");
    assert!(
        requests.len() <= usize::from(steps),
        "one request a frame: {} for {steps} frames",
        requests.len()
    );
    for params in &requests {
        assert_eq!(
            params,
            &[ParamId(34), ParamId(35)],
            "frequency and gain together"
        );
    }
}

/// The ID of the parameter `key` of `kind`.
fn param_id(kind: FxKind, key: &str) -> ParamId {
    (kind.params().iter())
        .find(|desc| desc.key == key)
        .map_or_else(|| panic!("{kind:?} has {key}"), |desc| desc.id)
}

/// Drags the display handle of `kind` at `at` (a point of its graph) by
/// `travel`, and checks that the drag sends parameter `key` alone, one
/// request a frame. Returns its value before and after.
fn display_drag(
    kind: FxKind,
    at: impl Fn(&lambda_ui::theme::graph::Graph) -> Pos2,
    travel: Vec2,
    key: &str,
) -> (f32, f32) {
    let (fake, mut ui) = open(kind, None);
    let id = param_id(kind, key);
    let before = engine_value(&fake, id.0);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the display");
    let start = at(&graph);
    let history = fake.history().len();
    let steps = 5;
    ui.drag(start, start + travel, steps, false);
    ui.frames(2);
    let requests: Vec<Vec<ParamId>> = (fake.history().into_iter().skip(history))
        .filter_map(|delta| match delta.change {
            Change::Sets(sets) => Some(touched(&sets)),
            _ => None,
        })
        .collect();
    assert!(!requests.is_empty(), "{kind:?} {key}: the drag sends");
    assert!(
        requests.len() <= usize::from(steps),
        "{kind:?} {key}: one request a frame, {} for {steps}",
        requests.len()
    );
    assert!(
        requests.iter().all(|params| params == &[id]),
        "{kind:?} {key} alone: {requests:?}"
    );
    (before, engine_value(&fake, id.0))
}

/// A drag of the reverb's `P` to the right lengthens the pre-delay.
#[test]
fn a_reverb_predelay_drag_sets_the_predelay() {
    let (before, after) = display_drag(
        FxKind::Reverb,
        |graph| graph.point(20.0, 0.0),
        Vec2::new(30.0, 0.0),
        "predelay_ms",
    );
    assert!(after > before, "{before} to {after}");
}

/// A drag of the reverb's `D` (at -60 dB) to the right lengthens the
/// decay.
#[test]
fn a_reverb_decay_drag_sets_the_decay() {
    let (before, after) = display_drag(
        FxKind::Reverb,
        |graph| graph.point(20.0 + 1_800.0, -60.0),
        Vec2::new(40.0, 0.0),
        "decay_ms",
    );
    assert!(after > before, "{before} to {after}");
}

/// A drag of the gated reverb's `P` sets its pre-delay.
#[test]
fn a_gated_reverb_predelay_drag_sets_the_predelay() {
    let (before, after) = display_drag(
        FxKind::GatedReverb,
        |graph| graph.point(5.0, 0.0),
        Vec2::new(20.0, 0.0),
        "predelay_ms",
    );
    assert!(after > before, "{before} to {after}");
}

/// A drag of the gated reverb's `G` (where the gate closes) sets the gate
/// time.
#[test]
fn a_gated_reverb_gate_drag_sets_the_gate_time() {
    let (before, after) = display_drag(
        FxKind::GatedReverb,
        |graph| graph.point(255.0, 0.0),
        Vec2::new(-30.0, 0.0),
        "gate_ms",
    );
    assert!(after < before, "{before} to {after}");
}

/// A drag of the gated reverb's `R` (at -60 dB) sets the release.
#[test]
fn a_gated_reverb_release_drag_sets_the_release() {
    let (before, after) = display_drag(
        FxKind::GatedReverb,
        |graph| graph.point(285.0, -60.0),
        Vec2::new(30.0, 0.0),
        "release_ms",
    );
    assert!(after > before, "{before} to {after}");
}

/// A drag of the delay's first repeat (`T`) to the right lengthens the
/// time.
#[test]
fn a_delay_first_repeat_drag_sets_the_time() {
    let (before, after) = display_drag(
        FxKind::Delay,
        |graph| graph.point(350.0, 0.0),
        Vec2::new(30.0, 0.0),
        "time_ms",
    );
    assert!(after > before, "{before} to {after}");
}

/// A drag of the delay's second repeat (`F`) up raises the feedback.
#[test]
fn a_delay_repeat_drag_sets_the_feedback() {
    let (before, after) = display_drag(
        FxKind::Delay,
        |graph| graph.point(700.0, 20.0 * 0.3_f32.log10()),
        Vec2::new(0.0, -30.0),
        "feedback_percent",
    );
    assert!(after > before, "{before} to {after}");
}

/// Each display drawn from parameter values has an accessible
/// description that names its values, as the controls read them.
#[test]
fn each_display_names_its_values() {
    let cases: [(FxKind, &[&str]); 7] = [
        (
            FxKind::Reverb,
            &["20.0 ms", "1.80 s", "-60 dB", "damping 50%"],
        ),
        (FxKind::GatedReverb, &["5.00 ms", "250 ms", "30.0 ms"]),
        (FxKind::Delay, &["350 ms", "30%", "ping-pong off"]),
        (FxKind::Chorus, &["0.80 Hz", "50%", "triangle", "90°"]),
        (FxKind::Flanger, &["0.25 Hz", "70%", "90°"]),
        (FxKind::Phaser, &["0.50 Hz", "70%", "sine"]),
        (
            FxKind::PitchShift,
            &["+0.09 st", "-0.09 st", "60% left", "60% right"],
        ),
    ];
    for (kind, words) in cases {
        let (_fake, mut ui) = open(kind, None);
        ui.ctx.enable_accesskit();
        ui.frames(2);
        let description = (ui.widgets.iter())
            .filter(|(role, ..)| *role == egui::accesskit::Role::Image)
            .map(|(_, label, _)| label.clone())
            .next()
            .unwrap_or_else(|| panic!("{kind:?}: a described display"));
        for word in words {
            assert!(
                description.contains(word),
                "{kind:?}: {word} in {description:?}"
            );
        }
    }
}

/// A dynamics view keeps a live history of the meter frames that it gets:
/// a known frame (input -10 dBFS, output -14 dBFS, 4 dB of reduction, the
/// detector at -10) gives that sample, the current point in words, and the
/// held reduction on the GR meter.
#[test]
fn a_dynamics_view_draws_its_live_history_and_point() {
    use lambda_protocol::{FxReduction, StripMeters};
    let (fake, mut ui) = open(FxKind::Compressor, Some(METERS));
    let frame = || MeterFrame {
        strips: vec![StripMeters {
            strip: StripRef::Channel(VOX),
            input: vec![-10.0],
            pre_fader: vec![-14.0],
            post_fader: vec![-14.0],
            reduction: vec![FxReduction { fx: FX, db: 4.0 }],
            automix: None,
            automix_open: false,
        }],
        fx: vec![FxMeters {
            fx: FX,
            input: vec![-10.0],
            output: vec![-14.0],
            values: vec![FxMeter {
                id: 1,
                value: -10.0,
            }],
            plugin: None,
        }],
        ..MeterFrame::default()
    };
    let mut painted = Vec::new();
    for _ in 0..10 {
        fake.send_meters(frame());
        painted = ui.frames(1);
    }
    let history = fx::history::drawn(&ui.ctx, FX);
    assert!(history.len() >= 5, "the history fills: {}", history.len());
    let last = history.last().expect("a sample");
    assert!((last.input + 10.0).abs() < 0.1, "input {}", last.input);
    assert!((last.output + 14.0).abs() < 0.1, "output {}", last.output);
    assert!(
        (last.reduction - 4.0).abs() < 0.1,
        "reduction {}",
        last.reduction
    );
    let curve = dynamics::drawn_transfer(&ui.ctx, FX, 0).expect("the curve");
    let point = format!("In -10.0 · Out {:.1} dB", curve.at(-10.0));
    assert!(contains(&painted, &point), "the point in words: {point}");
    assert!(contains(&painted, "4.0"), "the held reduction");
}

/// An EQ's analyser draws the spectra that it gets: a known frame into the
/// insert and out of it reaches the picture band by band. A dynamic EQ
/// draws its live curve from the band changes: band 1 down 6 dB gives a
/// dip of 6 dB that the set curve does not have, and no change gives none.
#[test]
fn an_eq_view_draws_its_spectra_and_its_live_dynamic_curve() {
    let (fake, mut ui) = open(FxKind::Eq4, Some(METERS));
    let input: Vec<f32> = (0..61_u8)
        .map(|band| -60.0 + f32::from(band) * 0.5)
        .collect();
    let output: Vec<f32> = input.iter().map(|db| db - 3.0).collect();
    let spectra =
        [(FxSide::Input, &input), (FxSide::Output, &output)].map(|(side, bands)| Spectrum {
            tap: SpectrumTap::Fx(FX, side),
            bands: bands.clone(),
            refused: None,
        });
    fake.send_meters(MeterFrame {
        spectra: spectra.into(),
        ..MeterFrame::default()
    });
    let painted = ui.frames(2);
    let (into, out) = eq::drawn_spectrum(&ui.ctx, FX);
    assert_eq!(into.len(), 61);
    // The readings fall at 20 dB/s from the frame, so allow two frames.
    for (drawn, sent) in into.iter().zip(&input).chain(out.iter().zip(&output)) {
        assert!((drawn - sent).abs() < 1.0, "{drawn} for {sent}");
    }
    assert!(contains(&painted, "Spectrum (dBFS"), "the legend");

    let (fake, mut ui) = open(FxKind::DynamicEq, Some(METERS));
    let send = |change: f32| {
        fake.send_meters(MeterFrame {
            fx: vec![FxMeters {
                fx: FX,
                input: vec![-10.0],
                output: vec![-10.0],
                values: vec![FxMeter {
                    id: 1,
                    value: change,
                }],
                plugin: None,
            }],
            ..MeterFrame::default()
        });
    };
    send(0.0);
    ui.frames(2);
    assert_eq!(eq::drawn_live(&ui.ctx, FX), None, "no band moves");
    send(-6.0);
    let painted = ui.frames(2);
    let live = eq::drawn_live(&ui.ctx, FX).expect("the live curve");
    let set = eq::drawn_curves(&ui.ctx, FX).expect("the set curve");
    let dip = (live.iter().zip(&set.whole))
        .map(|(live, set)| live - set)
        .fold(0.0, f32::min);
    assert!((dip + 6.0).abs() < 0.5, "the dip {dip}");
    assert!(
        contains(&painted, "Live: the dynamic bands now"),
        "the words"
    );
}

/// A delay view lights each repeat with the level that it carries now: a
/// steady input at -10 dBFS gives the first repeat (350 ms) an inner bar
/// up to -10 on the display's level axis, once the history holds 350 ms.
#[test]
fn a_delay_view_lights_its_repeats_from_the_input() {
    use lambda_ui::theme::Token;
    let (fake, mut ui) = open(FxKind::Delay, Some(METERS));
    let send = || {
        fake.send_meters(MeterFrame {
            fx: vec![FxMeters {
                fx: FX,
                input: vec![-10.0],
                output: vec![-12.0],
                values: Vec::new(),
                plugin: None,
            }],
            ..MeterFrame::default()
        });
    };
    // The accent rectangles in the display (the controls have their own).
    let lit = |shapes: &[Shape], display: Rect| -> Vec<Rect> {
        (shapes.iter())
            .filter_map(|shape| match shape {
                Shape::Rect(rect) if rect.fill == Token::Accent.color() => Some(rect.rect),
                _ => None,
            })
            .filter(|rect| display.contains_rect(*rect))
            .collect()
    };
    send();
    let shapes = frame_shapes(&mut ui);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the display");
    assert!(lit(&shapes, graph.rect).is_empty(), "no history yet");
    let mut shapes = Vec::new();
    for _ in 0..40 {
        send();
        shapes = frame_shapes(&mut ui);
    }
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the display");
    let first = graph.point(350.0, -10.0);
    let bars = lit(&shapes, graph.rect);
    assert!(
        bars.iter()
            .any(|bar| (bar.center().x - first.x).abs() < 1.0 && (bar.top() - first.y).abs() < 1.0),
        "the first repeat at {first:?} in {bars:?}"
    );
}

/// A UI with AccessKit on and `instance` in Vox's first insert, open, on a
/// 1600 x 1000 window.
fn open_named(instance: FxInstance) -> (FakeLink, Harness) {
    let (show, strip) = show_with(instance);
    let fake = FakeLink::new(show);
    fake.set_meters(Some(METERS));
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.size = Vec2::new(1600.0, 1000.0);
    ui.frames(3);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    ui.frames(2);
    (fake, ui)
}

/// The rectangle of the enabled control named `name` in the last frame.
fn control(ui: &Harness, name: &str) -> Option<Rect> {
    (ui.widgets.iter())
        .find(|(_, label, _)| label == name)
        .map(|(_, _, rect)| *rect)
}

/// Every parameter of every kind whose editor has blocks or a face (the
/// EQ, dynamics and multiband families; the character compressor in each
/// of its models) has a control in its editor, so no setting is out of
/// reach: a continuous parameter is a slider (a value box or a knob) and a
/// switch a check box, each named after the parameter for screen readers;
/// a choice shows its current option.
#[test]
fn every_parameter_has_a_control_in_its_editor() {
    let families = [FxFamily::Eq, FxFamily::Dynamics, FxFamily::Multiband];
    let mut instances: Vec<FxInstance> = (FxKind::KERNELS.into_iter())
        .filter(|kind| families.contains(&kind.family()))
        .map(|kind| FxInstance::new(FX, kind, Width::Mono))
        .collect();
    let model = param_id(FxKind::CharacterCompressor, "model");
    for index in 1..8u8 {
        let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
        instance.params.0.insert(model, f32::from(index));
        instances.push(instance);
    }
    let mut missing = Vec::new();
    for instance in instances {
        let kind = instance.kind;
        let model = instance.params.0.get(&model).copied().unwrap_or(0.0);
        let (_fake, ui) = open_named(instance.clone());
        for desc in kind.params() {
            let found = match desc.kind {
                lambda_model::ParamKind::Choice(labels) => {
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a choice index"
                    )]
                    let index = instance.params.value(desc).round().max(0.0) as usize;
                    let current = labels.get(index).copied().unwrap_or_default();
                    (ui.widgets.iter())
                        .any(|(_, label, _)| label == desc.name || label.ends_with(current))
                }
                // A ratio of steps may be its buttons: `Ratio: 4.0:1`.
                _ => (ui.widgets.iter()).any(|(_, label, _)| {
                    label == desc.name || label.starts_with(&format!("{}: ", desc.name))
                }),
            };
            if !found {
                missing.push(format!("{kind:?} (model {model}): {}", desc.name));
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

/// A drag on an EQ band's node and a drag on its block's value box set the
/// same parameter: band 2's node moves band 2's frequency (with its gain),
/// and band 2's Frequency box moves that frequency alone.
#[test]
fn an_eq_node_and_its_block_set_the_same_parameter() {
    let (fake, mut ui) = open_named(FxInstance::new(FX, FxKind::Eq4, Width::Mono));
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the EQ graph");
    let curves = eq::drawn_curves(&ui.ctx, FX).expect("the curves");
    let node = graph.point(curves.band_hz[1], 0.0);
    let before = fake.history().len();
    ui.drag(node, node + Vec2::new(40.0, 0.0), 4, false);
    ui.frames(2);
    let by_node = touched(&sets_since(&fake, before));
    assert!(
        by_node.contains(&ParamId(34)),
        "the node sets band 2's frequency"
    );
    let moved = engine_value(&fake, 34);

    ui.frames(1);
    let field = control(&ui, "Band 2 frequency").expect("band 2's Frequency box");
    assert!(
        field.top() > graph.rect.bottom(),
        "the box is in the block under the graph"
    );
    let before = fake.history().len();
    ui.drag(
        field.center(),
        field.center() + Vec2::new(0.0, -40.0),
        4,
        false,
    );
    ui.frames(2);
    assert_eq!(
        touched(&sets_since(&fake, before)),
        [ParamId(34)],
        "the box sets it alone"
    );
    assert!(engine_value(&fake, 34) > moved, "up raises it");
}

/// A face's stepped controls send only its model's steps
/// (`spec/dsp/character.md`, "Model traits"): the Bus model's ratio knob
/// moves among 2, 4 and 10; the FET model's ratio buttons set 4, 8, 12 and
/// 20.
#[test]
fn a_faces_stepped_controls_send_only_its_models_steps() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let ratio = param_id(FxKind::CharacterCompressor, "ratio");
    let steps = [2.0_f32, 4.0, 10.0];
    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 2.0);
    let (fake, mut ui) = open_named(instance);
    let knob = control(&ui, "Ratio").expect("the bus face's ratio knob");
    let mut sent = Vec::new();
    for travel in [-60.0, -400.0, 400.0] {
        let before = fake.history().len();
        ui.drag(
            knob.center(),
            knob.center() + Vec2::new(0.0, travel),
            6,
            false,
        );
        ui.frames(2);
        for set in sets_since(&fake, before) {
            if set.target == ParamRef::Fx(FX, ratio) {
                let ParamValue::Number(value) = set.value else {
                    panic!("a number");
                };
                assert!(steps.contains(&value), "{value} is a step");
                sent.push(value);
            }
        }
    }
    assert!(
        sent.contains(&10.0) && sent.contains(&2.0),
        "the drags reach both ends: {sent:?}"
    );

    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 3.0);
    let (fake, mut ui) = open_named(instance);
    for step in [8.0_f32, 20.0, 12.0] {
        let name = format!("Ratio: {step:.1}:1");
        let button = control(&ui, &name).unwrap_or_else(|| panic!("the FET face's {name}"));
        ui.click(button.center());
        ui.frames(2);
        assert!((engine_value(&fake, ratio.0) - step).abs() < 1e-6, "{name}");
    }
}

/// A dragged crossover stays between its neighbours
/// (`spec/dsp/multiband.md`): a long drag of the first one to the right
/// stops at the second.
#[test]
fn a_multiband_crossover_stays_between_its_neighbours() {
    let (fake, mut ui) = open(FxKind::Multiband, None);
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the band map");
    let handle = Pos2::new(graph.point(120.0, 0.0).x, graph.rect.center().y);
    ui.drag(handle, handle + Vec2::new(600.0, 0.0), 8, false);
    ui.frames(2);
    let first = engine_value(&fake, 1);
    let second = engine_value(&fake, 2);
    assert!(first > 120.0, "it moves: {first}");
    assert!(
        first <= second,
        "{first} stays under the next crossover {second}"
    );
}

/// A face says the truth of its effect: `Disabled` for a disabled one (not
/// `In`), and `Auto` in the release window while auto release sets the
/// release.
#[test]
fn a_face_shows_disabled_and_auto_release() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let auto = param_id(FxKind::CharacterCompressor, "auto_release");
    let ins = |disabled: bool| {
        let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
        instance.params.0.insert(model, 4.0);
        instance.params.0.insert(auto, 1.0);
        instance.disabled = disabled;
        let (_fake, mut ui) = open_named(instance);
        let painted = ui.frames(1);
        let count = painted.iter().filter(|line| line.text == "In").count();
        (painted, count)
    };
    let (_, enabled) = ins(false);
    let (painted, disabled) = ins(true);
    assert!(
        painted.iter().any(|line| line.text == "Disabled"),
        "the lamp says Disabled"
    );
    assert!(disabled < enabled, "and not In");
    assert!(
        painted.iter().any(|line| line.text == "Auto"),
        "the release window says Auto"
    );
}

/// A graphic EQ fader is a control as a value box is: named after its
/// parameter for screen readers, with its value, and the wheel over it
/// moves its band alone.
#[test]
fn a_graphic_eq_fader_is_a_named_control_that_the_wheel_moves() {
    let (fake, mut ui) = open_named(FxInstance::new(FX, FxKind::GraphicEq, Width::Mono));
    let desc = (FxKind::GraphicEq.params().iter())
        .find(|desc| desc.id == ParamId(18))
        .expect("band 18");
    let fader = control(&ui, desc.name).expect("the fader is a named control");
    let before = fake.history().len();
    ui.frame(vec![Event::PointerMoved(fader.center())]);
    ui.frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, 2.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    }]);
    ui.frames(2);
    assert_eq!(touched(&sets_since(&fake, before)), [ParamId(18)]);
    assert!(engine_value(&fake, 18) > 0.0, "the wheel up raises it");
}

/// With view access (or offline) an editor takes no input and says so:
/// the key source picker reads as disabled, and the bands of an EQ that
/// are in still show in (a band's In switch stays on, disabled).
#[test]
fn a_view_client_sees_the_truth_and_no_enabled_controls() {
    let (show, strip) = show_with(FxInstance::new(FX, FxKind::Compressor, Width::Mono));
    let fake = FakeLink::new(show);
    fake.set_access(lambda_protocol::Access::View);
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.frames(3);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    let painted = ui.open(Screen::Strip);
    assert!(contains(&painted, "Self"), "the key source shows");
    assert!(control(&ui, "Self").is_none(), "and takes no input");
    assert!(
        control(&ui, "Threshold").is_none(),
        "no value box takes input"
    );
}

/// The console EQ on a touch screen: a finger takes the Low band's
/// frequency and its gain apart (two knobs side by side there, not one
/// dual-concentric knob whose ring a finger cannot take), and each drag
/// moves its own parameter only.
#[test]
fn a_finger_takes_the_console_eqs_frequency_and_gain_apart() {
    let (show, strip) = show_with(FxInstance::new(FX, FxKind::ConsoleEq, Width::Mono));
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.app.view_mut().touch = lambda_ui::TouchMode::On;
    ui.size = Vec2::new(1024.0, 768.0);
    ui.frames(3);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    ui.frames(2);
    let freq = param_id(FxKind::ConsoleEq, "low_freq");
    let gain = param_id(FxKind::ConsoleEq, "low_gain_db");
    let at_freq = control(&ui, "Low frequency").expect("the frequency knob");
    let at_gain = control(&ui, "Low gain").expect("the gain knob");
    assert!(
        !at_freq.intersects(at_gain),
        "a finger tells them apart: {at_freq:?} {at_gain:?}"
    );
    for (rect, id) in [(at_freq, freq), (at_gain, gain)] {
        let before = fake.history().len();
        ui.drag(
            rect.center(),
            rect.center() + Vec2::new(0.0, -90.0),
            6,
            false,
        );
        ui.frames(2);
        assert_eq!(touched(&sets_since(&fake, before)), [id]);
    }
}

/// The opto face's peak reduction turns as the original's does: up (a
/// drag up, clockwise) for more reduction, so the threshold goes down. Its
/// window and its accessible name stay the threshold's.
#[test]
fn the_optos_peak_reduction_turns_up_for_more_reduction() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let threshold = param_id(FxKind::CharacterCompressor, "threshold_db");
    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 4.0);
    let (fake, mut ui) = open_named(instance);
    let knob = control(&ui, "Threshold").expect("the peak reduction knob");
    let before = engine_value(&fake, threshold.0);
    ui.drag(
        knob.center(),
        knob.center() + Vec2::new(0.0, -60.0),
        6,
        false,
    );
    ui.frames(2);
    let after = engine_value(&fake, threshold.0);
    assert!(after < before - 1.0, "{before} -> {after}");
}

/// A knob whose model uses part of the range (the FET's attack, 0.02 to
/// 0.8 ms) dragged past its end stays at the end while the pointer is
/// down: the view shows 0.80 ms with no warning, and sends nothing over it.
#[test]
fn a_dragged_knob_past_its_models_end_shows_the_end() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let attack = param_id(FxKind::CharacterCompressor, "attack_ms");
    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 3.0);
    instance.params.0.insert(attack, 0.4);
    let (fake, mut ui) = open_named(instance);
    let knob = control(&ui, "Attack").expect("the FET's attack knob");
    let before = fake.history().len();
    // The FET's attack is fastest fully clockwise, as on the original: a
    // long drag down runs past its slow end.
    ui.drag(
        knob.center(),
        knob.center() + Vec2::new(0.0, 500.0),
        8,
        true,
    );
    let painted = ui.frames(2);
    assert!(contains(&painted, "0.80 ms"), "the window shows the end");
    assert!(
        !contains(&painted, "\u{2192}"),
        "and no value that the model does not use"
    );
    for set in sets_since(&fake, before) {
        if let (ParamRef::Fx(_, id), ParamValue::Number(value)) = (set.target, set.value)
            && id == attack
        {
            assert!(value <= 0.8 + 1e-6, "{value} is in the model's range");
        }
    }
    ui.release(knob.center());
}

/// A disabled effect does not run, so its editor shows no live value: no
/// history, no current point, no detector reading, and no held gain
/// reduction, also while the engine (or a last frame) still has levels
/// of it.
#[test]
fn a_disabled_effect_shows_no_live_value() {
    use lambda_protocol::{FxReduction, StripMeters};
    let mut instance = FxInstance::new(FX, FxKind::Compressor, Width::Mono);
    instance.disabled = true;
    let (show, strip) = show_with(instance);
    let fake = FakeLink::new(show);
    fake.set_meters(Some(METERS));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    let mut painted = Vec::new();
    for _ in 0..10 {
        fake.send_meters(MeterFrame {
            strips: vec![StripMeters {
                strip: StripRef::Channel(VOX),
                input: vec![-10.0],
                pre_fader: vec![-14.0],
                post_fader: vec![-14.0],
                reduction: vec![FxReduction { fx: FX, db: 4.0 }],
                automix: None,
                automix_open: false,
            }],
            fx: vec![FxMeters {
                fx: FX,
                input: vec![-10.0],
                output: vec![-14.0],
                values: vec![FxMeter {
                    id: 1,
                    value: -10.0,
                }],
                plugin: None,
            }],
            ..MeterFrame::default()
        });
        painted = ui.frames(1);
    }
    assert!(contains(&painted, "Disabled"), "it says so");
    assert!(fx::history::drawn(&ui.ctx, FX).is_empty(), "no history");
    assert!(!contains(&painted, "In -10.0"), "no current point");
    assert!(!contains(&painted, "Detector"), "no detector reading");
    assert!(
        !painted.iter().any(|line| line.text == "4.0"),
        "no held reduction"
    );
}

/// A face knob whose model uses part of the range resets to the
/// parameter's default, not to the end of its travel: a double click on
/// the FET's attack (0.02 to 0.8 ms on that model) sends 10 ms.
#[test]
fn a_face_knob_resets_to_its_parameters_default() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let attack = param_id(FxKind::CharacterCompressor, "attack_ms");
    let default = (FxKind::CharacterCompressor.params().iter())
        .find(|desc| desc.id == attack)
        .expect("attack")
        .default;
    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 3.0);
    instance.params.0.insert(attack, 0.4);
    let (fake, mut ui) = open_named(instance);
    let knob = control(&ui, "Attack").expect("the FET's attack knob");
    ui.double_click(knob.center());
    assert!(
        (engine_value(&fake, attack.0) - default).abs() < 1e-6,
        "{} is the default {default}",
        engine_value(&fake, attack.0)
    );
}

/// On a touch screen the touch-and-slide fader of a face knob moves as the
/// knob does: the opto's peak reduction slides up for more reduction (a
/// lower threshold), and the fader carries the knob's legend.
#[test]
fn a_face_knobs_touch_slide_moves_as_the_knob() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let threshold = param_id(FxKind::CharacterCompressor, "threshold_db");
    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 4.0);
    let (show, strip) = show_with(instance);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    ui.app.view_mut().touch = lambda_ui::TouchMode::On;
    ui.size = Vec2::new(1024.0, 768.0);
    ui.frames(3);
    let view = ui.app.view_mut();
    view.select(strip);
    view.insert = Some(0);
    ui.open(Screen::Strip);
    ui.frames(2);
    let knob = control(&ui, "Threshold").expect("the peak reduction knob");
    ui.click(knob.center());
    let painted = ui.frames(3);
    let slide = (ui.widgets.iter())
        .filter(|(_, label, rect)| label == "Threshold" && rect.left() > knob.right())
        .map(|(_, _, rect)| *rect)
        .max_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the touch slide");
    assert!(
        painted
            .iter()
            .any(|line| line.text == "Peak reduction" && line.rect.left() >= slide.left() - 8.0),
        "the slide has the knob's legend"
    );
    let before = engine_value(&fake, threshold.0);
    ui.drag(
        slide.center(),
        slide.center() + Vec2::new(0.0, -80.0),
        8,
        false,
    );
    ui.frames(2);
    let after = engine_value(&fake, threshold.0);
    assert!(
        after < before - 1.0,
        "up is more reduction: {before} -> {after}"
    );
}

/// One pending value for each parameter, which every sender replaces: on
/// a slow link, a drag of the transfer curve's threshold and then a wheel
/// notch on the face's threshold knob leave the curve's handle at the
/// knob's value, not snapped back to the drag's.
#[test]
fn a_knob_turn_after_a_handle_drag_leads_the_graph() {
    let threshold = param_id(FxKind::CharacterCompressor, "threshold_db");
    let instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    let (fake, mut ui) = open_named(instance);
    fake.hold(true);
    let painted = ui.frames(2);
    let handle = support::harness::find(&painted, "T").center();
    ui.drag(handle, handle + Vec2::new(30.0, 0.0), 6, false);
    ui.frames(2);
    let dragged = engine_value(&fake, threshold.0);
    let knob = control(&ui, "Threshold").expect("the face's threshold knob");
    ui.scroll(knob.center(), Vec2::new(0.0, 40.0));
    let painted = ui.frames(3);
    let turned = engine_value(&fake, threshold.0);
    assert!(
        (turned - dragged).abs() > 0.1,
        "the notch moves it: {dragged} -> {turned}"
    );
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the transfer graph");
    let drawn = support::harness::find(&painted, "T").center().x;
    let at = graph.point(turned, 0.0).x;
    assert!(
        (drawn - at).abs() < 2.0,
        "the handle is at the knob's value: {drawn} against {at}"
    );
}

/// Reset in a stepped knob's typing card sends the parameter's default as
/// it is, not the nearest step: the Bus's release (steps 100, 300, 600 and
/// 1200 ms) resets to 150 ms.
#[test]
fn a_stepped_knobs_typing_reset_sends_the_default() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let release = param_id(FxKind::CharacterCompressor, "release_ms");
    let default = (FxKind::CharacterCompressor.params().iter())
        .find(|desc| desc.id == release)
        .expect("release")
        .default;
    let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
    instance.params.0.insert(model, 2.0);
    instance.params.0.insert(release, 600.0);
    let (fake, mut ui) = open_named(instance);
    let painted = ui.frames(1);
    ui.click(support::harness::find(&painted, "600 ms").center());
    let painted = ui.frames(2);
    // The card's Reset: the one nearest the release window.
    let window = support::harness::find(&painted, "600 ms").center();
    let reset = (painted.iter())
        .filter(|line| line.text == "Reset")
        .map(|line| line.rect.center())
        .min_by(|a, b| a.distance(window).total_cmp(&b.distance(window)))
        .expect("the typing card's Reset");
    ui.click(reset);
    ui.frames(2);
    assert!(
        (engine_value(&fake, release.0) - default).abs() < 1e-3,
        "{} is the default {default}",
        engine_value(&fake, release.0)
    );
}

/// A face is never squeezed: at every mouse size, every model's face has
/// its model choice whole and every legend on one line (a face beside its
/// live part keeps its roomy layout, else it goes under).
#[test]
fn every_face_keeps_its_model_choice_and_one_line_legends() {
    let model = param_id(FxKind::CharacterCompressor, "model");
    let names = [
        "VCA 160",
        "VU 60",
        "Console Bus",
        "FET 76",
        "Opto 2A",
        "Blue Opto",
        "Vari-Mu 67",
        "Stress VCA",
    ];
    for size in [
        Vec2::new(1280.0, 800.0),
        Vec2::new(1600.0, 1000.0),
        Vec2::new(2000.0, 1250.0),
    ] {
        for index in 0..8u8 {
            let mut instance = FxInstance::new(FX, FxKind::CharacterCompressor, Width::Mono);
            instance.params.0.insert(model, f32::from(index));
            let (show, strip) = show_with(instance);
            let fake = FakeLink::new(show);
            let mut ui = Harness::new(&fake);
            ui.size = size;
            ui.frames(3);
            let view = ui.app.view_mut();
            view.select(strip);
            view.insert = Some(0);
            ui.open(Screen::Strip);
            let painted = ui.frames(2);
            let name = names[usize::from(index)];
            assert!(
                !contains(&painted, "Model: "),
                "{name} at {size:?}: the model choice is whole"
            );
            for line in &painted {
                let plate = names.contains(&line.text.as_str());
                assert!(
                    plate || line.rect.height() < 24.0,
                    "{name} at {size:?}: {:?} is on one line",
                    line.text
                );
            }
        }
    }
}
