//! Effect views on the strip page: every curve view draws for every kind
//! of its family, handles and faders send only their parameters, the
//! drawn curves are the kernel's, meters move the detector dot, and a
//! view subscribes to its meters only while it shows. Faces and displays
//! fit every screen, read their live meters, and rest when disabled.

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
use support::harness::{Harness, contains, shows};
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
    let cases: [(FxKind, &[&str]); 12] = [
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
        (
            FxKind::Rotary,
            &["speed Slow", "0.8 Hz", "0.7 Hz", "90° apart", "balance 0%"],
        ),
        (
            FxKind::BassEnhancer,
            &[
                "up to 100 Hz",
                "at 50 Hz",
                "2nd 200 Hz",
                "4th 400 Hz",
                "0.0 dB",
            ],
        ),
        (
            FxKind::TransientShaper,
            &["attack 0.0 dB", "15.0 ms", "sustain 0.0 dB"],
        ),
        (
            FxKind::VocalTuner,
            &["Natural mode", "C Chromatic", "no live pitch"],
        ),
        (
            FxKind::Harmoniser,
            &[
                "AutoKey in C Major",
                "voice 1 +2 steps at 50% left",
                "voice 2 -3 steps at 50% right",
                "voice 3 off",
            ],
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
    open_on(instance, (Vec2::new(1600.0, 1000.0), false))
}

/// A UI with AccessKit on and `instance` in Vox's first insert, open, on a
/// window of `size`, in touch mode when `touch`. The engine sends FX
/// meters.
fn open_on(instance: FxInstance, (size, touch): (Vec2, bool)) -> (FakeLink, Harness) {
    let (show, strip) = show_with(instance);
    let fake = FakeLink::new(show);
    fake.set_meters(Some(METERS));
    let mut ui = Harness::new(&fake);
    ui.ctx.enable_accesskit();
    if touch {
        ui.app.view_mut().touch = lambda_ui::TouchMode::On;
    }
    ui.size = size;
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
/// of its models; the Valve Preamp and the Amp + Cab) has a control in its
/// editor, so no setting is out of
/// reach: a continuous parameter is a slider (a value box or a knob) and a
/// switch a check box, each named after the parameter for screen readers;
/// a choice shows its current option.
#[test]
fn every_parameter_has_a_control_in_its_editor() {
    let families = [FxFamily::Eq, FxFamily::Dynamics, FxFamily::Multiband];
    let mut instances: Vec<FxInstance> = (FxKind::KERNELS.into_iter())
        .filter(|kind| families.contains(&kind.family()))
        .chain([FxKind::ToneSaturation, FxKind::AmpCab])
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

/// The screens that an editor must fit: a 1280 x 800 laptop, a 1600 x
/// 1000 desktop (mouse), and a 1024 x 768 touch tablet.
const SCREENS: [(Vec2, bool); 3] = [
    (Vec2::new(1280.0, 800.0), false),
    (Vec2::new(1600.0, 1000.0), false),
    (Vec2::new(1024.0, 768.0), true),
];

/// A meter frame for the test FX: `level` dBFS into it and out of it, and
/// the detail meters `values` (`(id, value)`).
fn detail_frame(level: f32, values: &[(u16, f32)]) -> MeterFrame {
    MeterFrame {
        fx: vec![FxMeters {
            fx: FX,
            input: vec![level],
            output: vec![level],
            values: (values.iter())
                .map(|&(id, value)| FxMeter { id, value })
                .collect(),
            plugin: None,
        }],
        ..MeterFrame::default()
    }
}

/// The accessible name of the first enabled widget whose name starts with
/// `start`.
fn named(ui: &Harness, start: &str) -> String {
    (ui.widgets.iter())
        .map(|(_, label, _)| label)
        .find(|label| label.starts_with(start))
        .unwrap_or_else(|| panic!("no widget named {start}…"))
        .clone()
}

/// The accessible description of the effect's display.
fn display_words(ui: &Harness) -> String {
    (ui.widgets.iter())
        .find(|(role, ..)| *role == egui::accesskit::Role::Image)
        .map(|(_, label, _)| label.clone())
        .expect("a described display")
}

/// The Valve Preamp and Amp + Cab faces fit every screen: the plate, each
/// legend whole on one line in the window, and every knob and choice
/// button a named control.
#[test]
fn the_colour_faces_fit_every_screen_with_one_line_legends() {
    let faces: [(FxKind, &str, &[&str], &[&str]); 2] = [
        (
            FxKind::ToneSaturation,
            "Valve Preamp",
            &[
                "Drive", "Bass", "Treble", "Stage 2", "Stages", "Output", "Mix",
            ],
            &[
                "Drive",
                "Bass",
                "Treble",
                "Stage two drive",
                "Output",
                "Mix",
                "Stages: Single Triode",
                "Stages: Dual Stage",
            ],
        ),
        (
            FxKind::AmpCab,
            "Amp + Cab",
            &[
                "Amp", "Drive", "Bass", "Mid", "Treble", "Presence", "Output", "Cab", "Mix",
            ],
            &[
                "Drive",
                "Presence",
                "Output",
                "Mix",
                "Amp: Clean",
                "Amp: Bass",
                "Cab: Off",
                "Cab: 4x10 Bass",
            ],
        ),
    ];
    for (kind, plate, legends, controls) in faces {
        for screen in SCREENS {
            let (_fake, mut ui) = open_on(FxInstance::new(FX, kind, Width::Mono), screen);
            let painted = ui.frames(1);
            let at = format!("{kind:?} at {screen:?}");
            assert!(
                painted.iter().any(|line| line.text == plate && line.shown),
                "{at}: the plate"
            );
            for legend in legends {
                let lines: Vec<_> = (painted.iter())
                    .filter(|line| line.text == *legend)
                    .collect();
                assert!(!lines.is_empty(), "{at}: {legend} shows");
                for line in lines {
                    assert!(
                        line.shown && !line.cut && line.rect.height() < 24.0,
                        "{at}: {legend} is whole on one line: {:?}",
                        line.rect
                    );
                    assert!(
                        line.rect.bottom() <= screen.0.y,
                        "{at}: {legend} in the window"
                    );
                }
            }
            for name in controls {
                let rect = control(&ui, name).unwrap_or_else(|| panic!("{at}: {name}"));
                assert!(rect.bottom() <= screen.0.y, "{at}: {name} in the window");
            }
        }
    }
}

/// The Valve Preamp's tube glows with the live input and the drive: a
/// faint heater glow with no input, more at -6 dBFS in, more again with
/// more drive. A disabled preamp's tube is cold, also while the engine
/// still sends levels.
#[test]
fn the_valve_tube_glows_with_its_input_and_drive_and_is_cold_when_disabled() {
    let drive = param_id(FxKind::ToneSaturation, "drive_db");
    let glow = |words: &str| -> f32 {
        let percent = words
            .strip_prefix("Tube glow ")
            .and_then(|rest| rest.split('%').next())
            .unwrap_or_else(|| panic!("a glow in {words:?}"));
        percent.parse().expect("a percentage")
    };
    let glow_at = |drive_db: f32| {
        let mut instance = FxInstance::new(FX, FxKind::ToneSaturation, Width::Mono);
        instance.params.0.insert(drive, drive_db);
        let (fake, mut ui) = open_named(instance);
        let rest = named(&ui, "Tube");
        assert!(rest.ends_with("no input"), "{rest}");
        // The glow eases to its level.
        for _ in 0..90 {
            fake.send_meters(detail_frame(-6.0, &[]));
            ui.frames(1);
        }
        let live = named(&ui, "Tube");
        assert!(live.contains("input -6.0 dBFS"), "{live}");
        assert!(glow(&live) > glow(&rest), "{rest} -> {live}");
        glow(&live)
    };
    let low = glow_at(0.0);
    let high = glow_at(24.0);
    assert!(high > low + 5.0, "more drive, more glow: {low} -> {high}");

    let mut instance = FxInstance::new(FX, FxKind::ToneSaturation, Width::Mono);
    instance.disabled = true;
    let (fake, mut ui) = open_named(instance);
    for _ in 0..10 {
        fake.send_meters(detail_frame(-6.0, &[]));
        ui.frames(1);
    }
    assert_eq!(named(&ui, "Tube"), "Tube: disabled, cold");
}

/// The Amp + Cab's drive LEDs read the engine's `Drive level` meter, and
/// have no live value while the amp is disabled.
#[test]
fn the_amp_drive_leds_follow_the_drive_level_meter() {
    let (fake, mut ui) = open_named(FxInstance::new(FX, FxKind::AmpCab, Width::Mono));
    assert_eq!(named(&ui, "Drive level"), "Drive level: no live value");
    fake.send_meters(detail_frame(-12.0, &[(1, 3.0)]));
    ui.frames(2);
    assert_eq!(
        named(&ui, "Drive level"),
        "Drive level: 3.0 dBFS into the amp's stages"
    );

    let mut instance = FxInstance::new(FX, FxKind::AmpCab, Width::Mono);
    instance.disabled = true;
    let (fake, mut ui) = open_named(instance);
    fake.send_meters(detail_frame(-12.0, &[(1, 3.0)]));
    ui.frames(2);
    assert_eq!(named(&ui, "Drive level"), "Drive level: no live value");
}

/// Each control of a colour face sends its own parameter: the Valve
/// Preamp's Stages button and Drive knob; the Amp + Cab's Amp and Cab
/// buttons and Presence knob.
#[test]
fn the_colour_face_controls_set_their_parameters() {
    let cases: [(FxKind, &str, &str, f32); 3] = [
        (FxKind::ToneSaturation, "Stages: Dual Stage", "stages", 1.0),
        (FxKind::AmpCab, "Amp: Lead", "amp", 2.0),
        (FxKind::AmpCab, "Cab: 4x12 Stack", "cab", 3.0),
    ];
    for (kind, button, key, value) in cases {
        let (fake, mut ui) = open_named(FxInstance::new(FX, kind, Width::Mono));
        let id = param_id(kind, key);
        let before = fake.history().len();
        ui.click(control(&ui, button).expect("the button").center());
        ui.frames(2);
        assert_eq!(touched(&sets_since(&fake, before)), [id], "{button}");
        assert!((engine_value(&fake, id.0) - value).abs() < 1e-6, "{button}");
    }
    for (kind, knob, key) in [
        (FxKind::ToneSaturation, "Drive", "drive_db"),
        (FxKind::AmpCab, "Presence", "presence_db"),
    ] {
        let (fake, mut ui) = open_named(FxInstance::new(FX, kind, Width::Mono));
        let id = param_id(kind, key);
        let start = engine_value(&fake, id.0);
        let rect = control(&ui, knob).expect("the knob");
        let before = fake.history().len();
        ui.drag(
            rect.center(),
            rect.center() + Vec2::new(0.0, -60.0),
            6,
            false,
        );
        ui.frames(2);
        assert_eq!(touched(&sets_since(&fake, before)), [id], "{kind:?} {knob}");
        assert!(
            engine_value(&fake, id.0) > start + 1.0,
            "{kind:?}: up raises {knob}"
        );
    }
}

/// The reverb's display names what shapes the decay besides its length:
/// the early reflections, the bass decay and the wet cuts.
#[test]
fn the_reverb_display_names_its_early_reflections_bass_decay_and_cuts() {
    let mut instance = FxInstance::new(FX, FxKind::Reverb, Width::Mono);
    for (key, value) in [
        ("early_percent", 60.0),
        ("bass_decay", 1.6),
        ("low_cut_hz", 120.0),
        ("high_cut_hz", 8_000.0),
    ] {
        instance
            .params
            .0
            .insert(param_id(FxKind::Reverb, key), value);
    }
    let (_fake, ui) = open_named(instance);
    let words = display_words(&ui);
    for part in [
        "the lows fall to -60 dB in",
        "early reflections from",
        "wet low cut 120 Hz",
        "high cut",
    ] {
        assert!(words.contains(part), "{part} in {words:?}");
    }
}

/// The rotary's speed buttons set the speed, and a drag of its balance
/// handle (`B`) to the right moves the balance to the horn.
#[test]
fn the_rotary_speed_buttons_and_balance_handle_set_their_parameters() {
    let (fake, mut ui) = open_named(FxInstance::new(FX, FxKind::Rotary, Width::Mono));
    let speed = param_id(FxKind::Rotary, "speed");
    ui.click_text("Fast");
    assert!((engine_value(&fake, speed.0) - 1.0).abs() < 1e-6, "Fast");
    let (before, after) = display_drag(
        FxKind::Rotary,
        |graph| graph.point(0.0, 0.5),
        Vec2::new(40.0, 0.0),
        "balance_percent",
    );
    assert!(after > before, "{before} to {after}");
}

/// A drag of the sub synth's `F` to the right raises the frequency; a drag
/// of its `S` up from the floor turns the sub on.
#[test]
fn the_sub_synth_handles_set_the_frequency_and_the_sub() {
    let (before, after) = display_drag(
        FxKind::BassEnhancer,
        |graph| graph.point(100.0, 15.0),
        Vec2::new(40.0, 0.0),
        "freq_hz",
    );
    assert!(after > before, "{before} to {after}");
    let (before, after) = display_drag(
        FxKind::BassEnhancer,
        |graph| graph.point(50.0, -32.0),
        Vec2::new(0.0, -60.0),
        "sub_db",
    );
    assert!(before == f32::NEG_INFINITY, "the sub starts off");
    assert!(after.is_finite() && after > -32.0, "and goes on: {after}");
}

/// The transient shaper's `A` sets the attack up and the attack time
/// across; its `S` sets the sustain up.
#[test]
fn the_transient_shaper_handles_set_attack_time_and_sustain() {
    // At the defaults (no gain change, 15 ms) the test hit falls 60 dB in
    // 400 ms.
    let fall = |ms: f32| -60.0 * ms / 400.0;
    let attack = |graph: &lambda_ui::theme::graph::Graph| graph.point(15.0, fall(15.0));
    let (before, after) = display_drag(
        FxKind::TransientShaper,
        attack,
        Vec2::new(0.0, -40.0),
        "attack_db",
    );
    assert!(after > before, "attack {before} to {after}");
    let (before, after) = display_drag(
        FxKind::TransientShaper,
        attack,
        Vec2::new(40.0, 0.0),
        "attack_time_ms",
    );
    assert!(after > before, "attack time {before} to {after}");
    let (before, after) = display_drag(
        FxKind::TransientShaper,
        |graph| {
            let tail = graph.x.max * 0.7;
            graph.point(tail, fall(tail))
        },
        Vec2::new(0.0, -40.0),
        "sustain_db",
    );
    assert!(after > before, "sustain {before} to {after}");
}

/// The vocal tuner reads its live pitch from the detail meters: the
/// detected and target notes and the correction, in words and on the
/// display. An unvoiced input rests at `Unvoiced`; a disabled tuner has no
/// live pitch.
#[test]
fn the_vocal_tuner_reads_its_live_note_and_cents() {
    let (fake, mut ui) = open_named(FxInstance::new(FX, FxKind::VocalTuner, Width::Mono));
    fake.send_meters(detail_frame(-12.0, &[(1, 61.3), (2, 62.0), (3, 30.0)]));
    let painted = ui.frames(2);
    let words = display_words(&ui);
    assert!(
        words.contains("now C#4 → D4, a correction of +30 cents"),
        "{words}"
    );
    assert!(shows(&painted, "C#4 → D4"), "the readout");
    assert!(shows(&painted, "+30¢"), "the cents");

    fake.send_meters(detail_frame(-60.0, &[(1, 0.0), (2, 0.0), (3, 0.0)]));
    let painted = ui.frames(2);
    assert!(display_words(&ui).contains("now no voice"));
    assert!(shows(&painted, "Unvoiced"));
    // The meter's scale reads -50¢ and +50¢; no correction shows.
    assert!(
        (painted.iter())
            .filter(|line| line.text.ends_with('¢'))
            .all(|line| line.text == "-50¢" || line.text == "+50¢"),
        "no cents"
    );

    let mut instance = FxInstance::new(FX, FxKind::VocalTuner, Width::Mono);
    instance.disabled = true;
    let (fake, mut ui) = open_named(instance);
    fake.send_meters(detail_frame(-12.0, &[(1, 61.3), (2, 62.0), (3, 30.0)]));
    let painted = ui.frames(2);
    assert!(display_words(&ui).contains("now no live pitch"));
    assert!(!contains(&painted, "C#4"), "no live note");
}

/// The harmoniser names the note that each voice sings from the detected
/// input note (`spec/dsp/harmoniser.md`): in `AutoKey`, C4 in C major gives
/// E4 two scale steps up and G3 three down; in Fixed, D4 and A3 (two and
/// three semitones). Unvoiced, the voices show their intervals alone.
#[test]
fn the_harmoniser_names_each_voices_note_from_the_live_input() {
    let mode = param_id(FxKind::Harmoniser, "mode");
    for (fixed, voices) in [
        (
            false,
            ["voice 1 +2 steps (E4) at 50% left", "voice 2 -3 steps (G3)"],
        ),
        (
            true,
            ["voice 1 +2 st (D4) at 50% left", "voice 2 -3 st (A3)"],
        ),
    ] {
        let mut instance = FxInstance::new(FX, FxKind::Harmoniser, Width::Mono);
        instance
            .params
            .0
            .insert(mode, if fixed { 1.0 } else { 0.0 });
        let (fake, mut ui) = open_named(instance);
        fake.send_meters(detail_frame(-12.0, &[(1, 60.0)]));
        let painted = ui.frames(2);
        let words = display_words(&ui);
        assert!(words.contains("input C4"), "{words}");
        for voice in voices {
            assert!(words.contains(voice), "{voice} in {words:?}");
        }
        let first = if fixed {
            "V1 +2 → D4"
        } else {
            "V1 +2 → E4"
        };
        assert!(shows(&painted, first), "{first} on the display");

        fake.send_meters(detail_frame(-60.0, &[(1, 0.0)]));
        let painted = ui.frames(2);
        assert!(display_words(&ui).contains("input —"));
        assert!(shows(&painted, "V1 +2"), "the interval alone");
    }
}

/// The Delay's Tap button sets the tempo from the second tap: two taps
/// 0.5 s apart send 120 BPM and turn Sync on in the same request; a third
/// tap sends the tempo alone, as Sync is on.
#[test]
fn the_delay_tap_button_sets_the_tempo_and_turns_sync_on() {
    let (fake, mut ui) = open_named(FxInstance::new(FX, FxKind::Delay, Width::Mono));
    let tempo = param_id(FxKind::Delay, "tempo_bpm");
    let sync = param_id(FxKind::Delay, "sync");
    assert!(engine_value(&fake, sync.0) < 0.5, "Sync starts off");
    let tap = control(&ui, "Tap").expect("the Tap button").center();
    // A click takes three frames: 27 more make the gap 0.5 s.
    let tap_once = |ui: &mut Harness| {
        let before = fake.history().len();
        ui.click(tap);
        ui.frames(27);
        (fake.history().into_iter().skip(before))
            .filter_map(|delta| match delta.change {
                Change::Sets(sets) => Some(sets),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(tap_once(&mut ui).is_empty(), "one tap sets nothing");
    let requests = tap_once(&mut ui);
    assert_eq!(requests.len(), 1, "one request: {requests:?}");
    assert_eq!(touched(&requests[0]), [sync, tempo]);
    assert!((engine_value(&fake, tempo.0) - 120.0).abs() < 0.05);
    assert!(engine_value(&fake, sync.0) > 0.5, "Sync goes on");
    let requests = tap_once(&mut ui);
    assert_eq!(requests.len(), 1, "one request: {requests:?}");
    assert_eq!(touched(&requests[0]), [tempo], "Sync is on already");
    assert!((engine_value(&fake, tempo.0) - 120.0).abs() < 0.05);
}

/// The graphic EQ's Curve choice sets the curve, and the drawn response
/// follows it: with band 18 up 9 dB, Proportional Q draws another curve
/// than Constant Q, and it is the kernel's.
#[test]
fn the_graphic_eq_curve_choice_changes_the_drawn_curve() {
    let curve = param_id(FxKind::GraphicEq, "curve");
    let mut instance = FxInstance::new(FX, FxKind::GraphicEq, Width::Mono);
    instance.params.0.insert(ParamId(18), 9.0);
    let (fake, mut ui) = open_named(instance);
    let constant = eq::drawn_curves(&ui.ctx, FX)
        .expect("the curves")
        .whole
        .clone();
    let before = fake.history().len();
    ui.click(
        control(&ui, "Proportional Q")
            .expect("the curve choice")
            .center(),
    );
    ui.frames(3);
    assert_eq!(touched(&sets_since(&fake, before)), [curve]);
    assert!((engine_value(&fake, curve.0) - 1.0).abs() < 1e-6);
    let proportional = eq::drawn_curves(&ui.ctx, FX)
        .expect("the curves")
        .whole
        .clone();
    assert!(
        (constant.iter().zip(&proportional)).any(|(a, b)| (a - b).abs() > 0.1),
        "the curve changes"
    );
    let show = fake.show();
    let fx = show.fx(FX).expect("the graphic EQ");
    let values = (fx.kind.params().iter()).map(|desc| (desc.id, fx.params.value(desc)));
    let response = Response::new(fx.kind, values, show.rate).expect("a response");
    for (index, db) in proportional.iter().enumerate() {
        let expected = response.db(eq::point_hz(index));
        assert!(
            (db - expected).abs() < 1e-4,
            "point {index}: {db} against {expected}"
        );
    }
}

/// The painted band nodes (`1` to `12`) in the EQ graph, by label.
fn eq12_nodes(ui: &Harness, painted: &[support::harness::Painted]) -> Vec<(String, Rect)> {
    let graph = fx::drawn_graph(&ui.ctx, FX, 0).expect("the EQ graph");
    (painted.iter())
        .filter(|line| graph.rect.expand(2.0).contains(line.rect.center()))
        // Plain numbers only: the gain axis has `+6` and `+12`.
        .filter(|line| line.text.bytes().all(|byte| byte.is_ascii_digit()))
        .filter(|line| line.text.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)))
        .map(|line| (line.text.clone(), line.rect))
        .collect()
}

/// The bands whose blocks show in the window, by their Frequency control
/// (a narrow block's title is its number alone).
fn eq12_blocks(ui: &Harness) -> Vec<u8> {
    (1..=12)
        .filter(|band| {
            control(ui, &format!("Band {band} frequency"))
                .is_some_and(|rect| rect.bottom() <= ui.size.y)
        })
        .collect()
}

/// The 12-band EQ draws all twelve band nodes on its graph on every
/// screen. On a mouse screen all twelve blocks show; on the touch tablet
/// the blocks show a bank of six, and the bank follows the bank switch and
/// a click on a node.
#[test]
fn the_eq12_draws_twelve_nodes_and_banks_its_blocks_on_a_tablet() {
    for screen in SCREENS {
        let (_fake, mut ui) = open_on(FxInstance::new(FX, FxKind::Eq12, Width::Mono), screen);
        let painted = ui.frames(1);
        let mut nodes: Vec<String> = eq12_nodes(&ui, &painted)
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        nodes.sort_by_key(|label| label.parse::<u8>().unwrap_or_default());
        nodes.dedup();
        let all: Vec<String> = (1..=12).map(|n: u8| n.to_string()).collect();
        assert_eq!(nodes, all, "{screen:?}: every node");
        let (_, touch) = screen;
        if touch {
            assert_eq!(eq12_blocks(&ui), [1, 2, 3, 4, 5, 6], "{screen:?}");
            assert!(control(&ui, "1–6").is_some() && control(&ui, "7–12").is_some());
        } else {
            assert_eq!(
                eq12_blocks(&ui),
                (1..=12).collect::<Vec<u8>>(),
                "{screen:?}"
            );
            assert!(!shows(&painted, "7–12"), "{screen:?}: no bank switch");
        }
    }

    let (_fake, mut ui) = open_on(FxInstance::new(FX, FxKind::Eq12, Width::Mono), SCREENS[2]);
    ui.click(control(&ui, "7–12").expect("the bank switch").center());
    let painted = ui.frames(2);
    assert_eq!(eq12_blocks(&ui), [7, 8, 9, 10, 11, 12], "the second bank");
    let (_, node) = (eq12_nodes(&ui, &painted).into_iter())
        .find(|(label, _)| label == "3")
        .expect("node 3");
    ui.click(node.center());
    ui.frames(2);
    assert_eq!(eq12_blocks(&ui), [1, 2, 3, 4, 5, 6], "node 3's bank");
}
