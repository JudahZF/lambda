//! Renders the Lambda operator UI to PNG files, for design review: the real
//! `LambdaApp` on the fake engine with a realistic show, drawn by a small
//! software rasteriser. No window, no display server and no GPU.
//!
//! `cargo run -p lambda-screens --release -- [out-dir] [name-filter] [sizes]`
//! writes `<out-dir>/<variant>/<picture>.png` (default out-dir
//! `target/screens`). A name filter keeps the pictures or the variants whose
//! name holds it; `sizes` (comma-separated parts of variant names, such as
//! `1080p-100,1080p-85`) keeps those variants only.

mod fixture;
mod raster;

use std::path::{Path, PathBuf};

use egui::{Event, Pos2, RawInput, Rect, Shape, Vec2};
use lambda_model::{FxKind, InsertSlot, ObjectRef, StripRef};
use lambda_protocol::Access;
use lambda_ui::screens::patch::PatchMode;
use lambda_ui::screens::personal::SendGroup;
use lambda_ui::screens::scenes::{SceneTab, ScopeOf};
use lambda_ui::screens::setup::Page;
use lambda_ui::{
    Connector, DisplayScale, EngineLink, FakeLink, FoundEngine, HostNotice, HostState, LambdaApp,
    NoticeLevel, Overlay, PairingCode, PairingRequest, SavedEngine, Screen,
};

/// A window size in system pixels and a display scale. The picture has
/// the window's size; the layout has it divided by the scale.
struct Variant {
    name: &'static str,
    window: Vec2,
    scale: DisplayScale,
}

impl Variant {
    /// The layout size: the window's size divided by the scale.
    fn size(&self) -> Vec2 {
        self.window / self.scale.factor()
    }
}

/// The windows of the pictures: a 15.6-inch 1080p console screen at 100 %
/// and 85 %. 1920 × 1080 layout pixels is the smallest window that the UI
/// supports; a phone UI is a separate product.
const VARIANTS: [Variant; 2] = [
    Variant {
        name: "1080p-100",
        window: Vec2::new(1920.0, 1080.0),
        scale: DisplayScale::X100,
    },
    Variant {
        name: "1080p-85",
        window: Vec2::new(1920.0, 1080.0),
        scale: DisplayScale::X85,
    },
];

/// A connector with one engine found and one saved, every address on the
/// same fake engine.
struct Fixed(FakeLink);

impl Connector for Fixed {
    fn found(&mut self) -> Vec<FoundEngine> {
        vec![FoundEngine {
            name: "Stage rack".to_owned(),
            address: "10.0.0.5:5190".to_owned(),
        }]
    }

    fn saved(&self) -> Vec<SavedEngine> {
        vec![SavedEngine {
            name: "FOH".to_owned(),
            address: "10.0.0.9:5190".to_owned(),
        }]
    }

    fn connect(&mut self, _address: &str, _code: Option<PairingCode>) -> Box<dyn EngineLink> {
        Box::new(self.0.clone())
    }

    fn local(&mut self) -> Box<dyn EngineLink> {
        Box::new(self.0.clone())
    }

    fn forget(&mut self, _address: &str) {}
}

/// The app on the fake engine, its clock, and what the last frame painted.
struct Rig {
    ctx: egui::Context,
    app: LambdaApp,
    fake: FakeLink,
    ids: fixture::Ids,
    host: HostState,
    size: Vec2,
    /// Picture pixels per layout pixel.
    scale: f32,
    time: f64,
    textures: raster::Textures,
    primitives: Vec<egui::epaint::ClippedPrimitive>,
    /// The text of the last frame and where it is.
    texts: Vec<(String, Rect)>,
    /// True to paint the sheet of switches over the app ([`switches`]).
    sheet: bool,
    /// The travel of each fader of the last frame, while the context has
    /// AccessKit on.
    faders: Vec<Rect>,
}

impl Rig {
    fn new(variant: &Variant) -> Self {
        let (show, ids) = fixture::show();
        let fake = fixture::engine(show);
        fixture::set_clients(&fake, ids.mon);
        let ctx = egui::Context::default();
        let app = LambdaApp::new(&ctx, Box::new(fake.clone()), None)
            .with_connector(Box::new(Fixed(fake.clone())));
        let mut rig = Self {
            ctx,
            app,
            fake,
            ids,
            host: HostState {
                notices: vec![HostNotice {
                    level: NoticeLevel::Warn,
                    title: "Network",
                    message: "Stage rack: the secondary link is down. Audio runs on the primary."
                        .into(),
                    actions: Vec::new(),
                }],
                pairing: None,
            },
            size: variant.size(),
            scale: variant.scale.factor(),
            time: 0.0,
            textures: raster::Textures::default(),
            primitives: Vec::new(),
            texts: Vec::new(),
            sheet: false,
            faders: Vec::new(),
        };
        let view = rig.app.view_mut();
        view.scale = variant.scale;
        view.select(StripRef::Channel(rig.ids.snare));
        rig.frames(4);
        rig
    }

    /// Runs one frame with `events`, with the meters of this instant.
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 30.0;
        self.fake
            .send_meters(fixture::meters(&self.fake.show(), self.time));
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let (app, host, sheet) = (&mut self.app, &self.host, self.sheet);
        let output = self.ctx.run_ui(input, |ui| {
            app.frame_with_host(ui, host);
            if sheet {
                switches(ui.ctx());
            }
        });
        if let Some(update) = &output.platform_output.accesskit_update {
            self.faders = (update.nodes.iter())
                .filter(|(_, node)| node.label() == Some("Fader"))
                .filter_map(|(_, node)| node.bounds())
                .map(|bounds| {
                    #[allow(clippy::cast_possible_truncation, reason = "points on a screen")]
                    let at = |x: f64, y: f64| Pos2::new(x as f32, y as f32);
                    Rect::from_min_max(at(bounds.x0, bounds.y0), at(bounds.x1, bounds.y1))
                })
                .collect();
        }
        self.textures.set(&output.textures_delta);
        self.texts.clear();
        for clipped in &output.shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut self.texts);
        }
        self.primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        self.textures.free(&output.textures_delta);
    }

    fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame(Vec::new());
        }
    }

    /// Clicks the first shown `text`, top to bottom. False if none shows.
    fn click_text(&mut self, text: &str) -> bool {
        let Some(at) = self.find(text) else {
            eprintln!("  no {text:?} to click");
            return false;
        };
        self.click(at);
        true
    }

    fn find(&self, text: &str) -> Option<Pos2> {
        (self.texts.iter())
            .filter(|(line, _)| line == text)
            .map(|(_, rect)| rect.center())
            .min_by(|a, b| {
                (a.y, a.x)
                    .partial_cmp(&(b.y, b.x))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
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
        // Away, so no hover shows in the picture.
        self.frame(vec![Event::PointerGone]);
        self.frames(2);
    }

    /// A tap of a finger at `pos`: the touch and the pointer events that
    /// a touch screen gives, then a frame with no pointer.
    fn tap(&mut self, pos: Pos2) {
        let touch = |phase| Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos,
            force: None,
        };
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![
            touch(egui::TouchPhase::Start),
            Event::PointerMoved(pos),
            button(true),
        ]);
        self.frame(vec![
            touch(egui::TouchPhase::End),
            button(false),
            Event::PointerGone,
        ]);
        self.frames(2);
    }

    /// Taps the first shown `text`, top to bottom. False if none shows.
    fn tap_text(&mut self, text: &str) -> bool {
        let Some(at) = self.find(text) else {
            eprintln!("  no {text:?} to tap");
            return false;
        };
        self.tap(at);
        true
    }

    /// Taps each of `texts` in turn: keys of a pad or the keyboard. False
    /// if one does not show.
    fn tap_keys(&mut self, texts: &[&str]) -> bool {
        texts.iter().all(|text| self.tap_text(text))
    }

    fn key(&mut self, key: egui::Key) {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        self.frames(2);
    }

    /// Scrolls the area under `at` by `delta` points.
    fn scroll(&mut self, at: Pos2, delta: Vec2) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }]);
        self.frame(vec![Event::PointerGone]);
        self.frames(2);
    }

    fn open(&mut self, screen: Screen) {
        self.app.view_mut().screen = screen;
        self.frames(4);
        // An effect editor's live displays fill over their history: five
        // seconds of meter frames, as an operator sees after a moment.
        if screen == Screen::Strip && self.app.view_mut().insert.is_some() {
            self.frames(150);
        }
    }

    fn overlay(&mut self, screen: Screen, overlay: Overlay) {
        let view = self.app.view_mut();
        view.screen = screen;
        view.overlay = Some((overlay, Pos2::new(self.size.x * 0.3, 140.0)));
        self.frames(4);
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "window sizes in whole pixels"
        )]
        let (width, height) = (
            (self.size.x * self.scale).round() as usize,
            (self.size.y * self.scale).round() as usize,
        );
        let mut picture = raster::Picture::new(width, height);
        picture.paint(&self.primitives, &self.textures, self.scale);
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        #[allow(clippy::cast_possible_truncation, reason = "window sizes are small")]
        let mut encoder = png::Encoder::new(file, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(&picture.rgb())
            .map_err(std::io::Error::other)
    }
}

/// Collects the text shapes that their clip shows.
fn collect(shape: &Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
    match shape {
        Shape::Text(text) => {
            let rect = text.galley.rect.translate(text.pos.to_vec2());
            if clip.contains(rect.center()) {
                // A cut line is what it shows: its glyphs, `…` among them.
                let shown = if text.galley.elided {
                    (text.galley.rows.iter())
                        .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
                        .collect()
                } else {
                    text.galley.job.text.clone()
                };
                out.push((shown, rect));
            }
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, clip, out)),
        _ => {}
    }
}

/// Opens insert `index` of the strip named `name` on the strip page. False
/// when the show has no such strip.
fn open_insert(rig: &mut Rig, name: &str, index: u8) -> bool {
    let show = rig.fake.show();
    let Some(strip) = (show.strips()).find(|strip| strip.name() == name) else {
        eprintln!("  no strip {name}");
        return false;
    };
    let view = rig.app.view_mut();
    view.select(strip.strip_ref());
    view.insert = Some(index);
    rig.open(Screen::Strip);
    true
}

/// Puts a new `kind` in the Snare's fourth insert (empty in the show) and
/// opens it on the strip page.
fn added(rig: &mut Rig, kind: FxKind) -> bool {
    let slot = InsertSlot {
        strip: StripRef::Channel(rig.ids.snare),
        index: 3,
    };
    let Ok(edit) = lambda_ui::edits::create_fx(&rig.fake.show(), slot, kind) else {
        return false;
    };
    rig.fake.commit(lambda_model::Change::Edits(vec![edit]));
    rig.app.view_mut().insert = Some(3);
    rig.open(Screen::Strip);
    true
}

/// Sets parameters of the first FX of `kind` in the show, by key.
fn set_params(rig: &mut Rig, kind: FxKind, sets: &[(&str, f32)]) {
    let show = rig.fake.show();
    let snare = show.strip(StripRef::Channel(rig.ids.snare)).ok();
    let on_snare =
        |id: lambda_model::FxId| snare.is_some_and(|strip| strip.inserts().contains(&Some(id)));
    let Some(fx) = (show.fx.iter()).find(|fx| fx.kind == kind && on_snare(fx.id)) else {
        return;
    };
    let sets = (sets.iter())
        .filter_map(|(key, value)| {
            let desc = kind.params().iter().find(|desc| desc.key == *key)?;
            Some(lambda_model::ParamSet {
                target: lambda_model::ParamRef::Fx(fx.id, desc.id),
                value: lambda_model::ParamValue::Number(*value),
                ramp: None,
            })
        })
        .collect();
    rig.fake.commit(lambda_model::Change::Sets(sets));
}

/// Sets the bypass and the disabled state of the first FX of `kind` on the
/// Snare, as the operator's switches do. Returns true.
fn fx_state(rig: &mut Rig, kind: FxKind, bypass: bool, disabled: bool) -> bool {
    let show = rig.fake.show();
    let snare = show.strip(StripRef::Channel(rig.ids.snare)).ok();
    let on_snare =
        |id: lambda_model::FxId| snare.is_some_and(|strip| strip.inserts().contains(&Some(id)));
    let Some(fx) = (show.fx.iter()).find(|fx| fx.kind == kind && on_snare(fx.id)) else {
        return false;
    };
    let id = fx.id;
    rig.fake
        .commit(lambda_model::Change::Sets(vec![lambda_model::ParamSet {
            target: lambda_model::ParamRef::FxBypass(id),
            value: lambda_model::ParamValue::Switch(bypass),
            ramp: None,
        }]));
    if disabled {
        rig.fake.commit(lambda_model::Change::Edits(vec![
            lambda_model::Edit::SetFxDisabled {
                fx: id,
                disabled: true,
            },
        ]));
    }
    rig.frames(3);
    true
}

/// Puts a new character compressor in the Snare's fourth insert with its
/// model at `model` (the index of the `model` choice), and opens it.
fn character(rig: &mut Rig, model: u8) -> bool {
    if !added(rig, FxKind::CharacterCompressor) {
        return false;
    }
    let show = rig.fake.show();
    let Some(fx) = (show.fx.iter()).find(|fx| fx.kind == FxKind::CharacterCompressor) else {
        return false;
    };
    let Some(desc) = (fx.kind.params().iter()).find(|desc| desc.key == "model") else {
        return false;
    };
    rig.fake
        .commit(lambda_model::Change::Sets(vec![lambda_model::ParamSet {
            target: lambda_model::ParamRef::Fx(fx.id, desc.id),
            value: lambda_model::ParamValue::Number(f32::from(model)),
            ramp: None,
        }]));
    rig.frames(3);
    true
}

/// The editor window of the plug-in pictures, in window pixels: as large as
/// a big plug-in's, so the card scales it down where it does not fit.
const PLUGIN_WINDOW: (u16, u16) = (1200, 750);

/// Puts a plug-in in the Snare's fourth insert, with a rack that missed a
/// block and was replaced once, and opens its card. With `window`, its
/// editor is a [`PLUGIN_WINDOW`] picture with a frame and a cross, so a cut
/// shows; without, no picture comes, and after the wait the card shows the
/// parameters.
fn plugin(rig: &mut Rig, window: bool) -> bool {
    let slot = InsertSlot {
        strip: StripRef::Channel(rig.ids.snare),
        index: 3,
    };
    let (plugin, _) = lambda_ui::fake::fake_plugins().remove(0);
    let Ok(edit) = lambda_ui::edits::create_plugin(&rig.fake.show(), slot, plugin) else {
        return false;
    };
    let lambda_model::Edit::CreateFx { fx, .. } = &edit else {
        return false;
    };
    let id = fx.id;
    rig.fake.commit(lambda_model::Change::Edits(vec![edit]));
    let mut report = fixture::host_report(None);
    report.racks.push(fixture::rack(id));
    rig.fake.send_host(report);
    let (width, height) = PLUGIN_WINDOW;
    if window {
        rig.fake.set_window(id, width, height, [38, 34, 52]);
    }
    rig.app.view_mut().insert = Some(slot.index);
    rig.open(Screen::Strip);
    if window {
        let line = [230, 190, 60];
        for part in [
            (0, 0, width, 6),
            (0, height - 6, width, 6),
            (0, 0, 6, height),
            (width - 6, 0, 6, height),
            (0, height / 2 - 1, width, 2),
            (width / 2 - 1, 0, 2, height),
        ] {
            rig.fake.paint(part, line);
            rig.frames(2);
        }
    } else {
        rig.frames(30);
    }
    true
}

/// Makes a bus the mix and opens the Snare's EQ card: with `sends`, the
/// first aux bus that the Snare sends to; else the first one that it does
/// not send to.
fn mix_shot(rig: &mut Rig, sends: bool) -> bool {
    let show = rig.fake.show();
    let snare = StripRef::Channel(rig.ids.snare);
    let Some(bus) = (show.buses.iter())
        .filter(|bus| bus.preset != lambda_model::BusPreset::Main)
        .find(|bus| lambda_ui::screens::strip::find_send(&show, snare, bus.id).is_some() == sends)
    else {
        return false;
    };
    let view = rig.app.view_mut();
    view.mix = Some(StripRef::Bus(bus.id));
    view.insert = Some(1);
    rig.open(Screen::Strip);
    true
}

/// A picture: its name and how to get there from a fresh rig. A picture
/// that returns false is not written (it does not apply to the variant).
type Shot = (&'static str, fn(&mut Rig) -> bool);

const SHOTS: &[Shot] = &[
    ("mixer", |rig| {
        rig.open(Screen::Mixer);
        true
    }),
    ("mixer-mix", |rig| {
        let mon = StripRef::Bus(rig.ids.mon);
        rig.app.view_mut().toggle_mix(mon);
        rig.open(Screen::Mixer);
        true
    }),
    ("mixer-warnings", |rig| {
        warnings(rig);
        true
    }),
    // A show over the DSP budget, as with a wrong cost table: the banner
    // says what gives room, with Setup and "Measure again".
    ("mixer-over-budget", |rig| {
        let mut report = fixture::host_report(None);
        report.unadmitted = vec![lambda_protocol::Reason {
            limit: lambda_protocol::Limit::DspBudget,
            needed: 2_190_000,
            available: 930_000,
            objects: {
                let show = rig.fake.show();
                let channels = show.channels.iter().map(|ch| ObjectRef::Channel(ch.id));
                let buses = show.buses.iter().map(|bus| ObjectRef::Bus(bus.id));
                let fx = show.fx.iter().map(|fx| ObjectRef::Fx(fx.id));
                channels.chain(buses).chain(fx).collect()
            },
        }];
        rig.fake.send_host(report);
        rig.open(Screen::Mixer);
        true
    }),
    ("mixer-warnings-list", |rig| {
        warnings(rig);
        // Where the states fold into one switch, its list.
        let Some(at) = (rig.texts.iter())
            .find(|(text, _)| text.ends_with(" warnings"))
            .map(|(_, rect)| rect.center())
        else {
            return false;
        };
        rig.click(at);
        true
    }),
    ("mixer-dca-spill", |rig| {
        let dca = rig.ids.dca;
        rig.app.view_mut().toggle_spill(dca);
        rig.open(Screen::Mixer);
        true
    }),
    ("mixer-typed-cannot-read", |rig| {
        rig.open(Screen::Mixer);
        // Lead Vox is selected; type into the first fader level.
        let Some(at) = rig.find("-3.0") else {
            eprintln!("  no -3.0 level");
            return false;
        };
        rig.click(at);
        rig.frame(vec![Event::Text("loud".into())]);
        rig.key(egui::Key::Enter);
        true
    }),
    // No insert card: the input popout, the sends and the output.
    ("strip-input", |rig| {
        rig.app.view_mut().insert = None;
        rig.open(Screen::Strip);
        true
    }),
    // A channel with a remote preamp: its rows are in the input card.
    ("strip-preamp", |rig| {
        let kick = StripRef::Channel(rig.ids.kick);
        rig.app.view_mut().select(kick);
        rig.app.view_mut().insert = None;
        rig.open(Screen::Strip);
        true
    }),
    // A dual-stage valve on Kick In: the input card's preamp model zone.
    ("strip-preamp-model", |rig| {
        let kick = StripRef::Channel(rig.ids.kick);
        let sets = [(1, 1.0), (3, 16.0), (5, 2.0), (6, 70.0)]
            .map(|(id, value)| lambda_model::ParamSet {
                target: lambda_model::ParamRef::Preamp(rig.ids.kick, lambda_model::ParamId(id)),
                value: lambda_model::ParamValue::Number(value),
                ramp: None,
            })
            .to_vec();
        rig.fake.commit(lambda_model::Change::Sets(sets));
        rig.app.view_mut().select(kick);
        rig.app.view_mut().insert = None;
        rig.open(Screen::Strip);
        true
    }),
    // Eight inserts with an FX: the column of blocks is compact.
    ("strip-full", |rig| {
        let kinds = [
            FxKind::Eq8,
            FxKind::DeEsser,
            FxKind::Limiter,
            FxKind::Delay,
            FxKind::Chorus,
        ];
        let strip = StripRef::Channel(rig.ids.snare);
        for (index, kind) in (3u8..).zip(kinds) {
            let slot = InsertSlot { strip, index };
            let Ok(edit) = lambda_ui::edits::create_fx(&rig.fake.show(), slot, kind) else {
                return false;
            };
            rig.fake.commit(lambda_model::Change::Edits(vec![edit]));
        }
        rig.app.view_mut().insert = Some(2);
        rig.open(Screen::Strip);
        true
    }),
    // A bus's own strip page: its input card and its own fader.
    ("strip-bus", |rig| {
        let mon = StripRef::Bus(rig.ids.mon);
        rig.app.view_mut().select(mon);
        rig.app.view_mut().insert = None;
        rig.open(Screen::Strip);
        true
    }),
    // A bus is the mix: the mix column shows the Snare's send to it.
    ("strip-mix-send", |rig| mix_shot(rig, true)),
    // A bus that the Snare does not send to is the mix: "+ Send".
    ("strip-mix-no-send", |rig| mix_shot(rig, false)),
    ("strip-plugin", |rig| plugin(rig, true)),
    ("strip-plugin-parameters", |rig| plugin(rig, false)),
    ("strip-eq", |rig| {
        rig.app.view_mut().insert = Some(1);
        rig.open(Screen::Strip);
        true
    }),
    ("strip-eq-shaped", |rig| {
        // The 4-band EQ with each band moved, so its fills show.
        let sets = [
            ("band1_gain_db", 4.5),
            ("band2_gain_db", -3.5),
            ("band2_q", 1.6),
            ("band3_gain_db", 2.5),
            ("band4_shape", 2.0),
            ("band4_gain_db", -2.0),
        ];
        set_params(rig, FxKind::Eq4, &sets);
        rig.app.view_mut().insert = Some(1);
        rig.open(Screen::Strip);
        true
    }),
    ("strip-compressor", |rig| {
        rig.app.view_mut().insert = Some(2);
        rig.open(Screen::Strip);
        true
    }),
    ("strip-compressor-touched", |rig| {
        // A finger on Threshold brings it to the touch-and-slide fader.
        rig.app.view_mut().insert = Some(2);
        rig.open(Screen::Strip);
        let Some(name) = rig.find("Threshold") else {
            return false;
        };
        rig.click(name + Vec2::new(0.0, 30.0));
        rig.frames(2);
        true
    }),
    ("strip-compressor-disabled", |rig| {
        // A disabled compressor: no live value anywhere in its editor.
        if !fx_state(rig, FxKind::Compressor, false, true) {
            return false;
        }
        rig.app.view_mut().insert = Some(2);
        rig.open(Screen::Strip);
        rig.frames(4);
        true
    }),
    ("strip-character-fet-touched", |rig| {
        // A finger on the FET's attack brings it to the touch slide.
        if !character(rig, 3) {
            return false;
        }
        let Some(legend) = rig.find("Attack") else {
            return false;
        };
        rig.click(legend + Vec2::new(0.0, 48.0));
        rig.frames(3);
        true
    }),
    ("strip-gate", |rig| {
        rig.app.view_mut().insert = Some(0);
        rig.open(Screen::Strip);
        true
    }),
    ("strip-hplp", |rig| open_insert(rig, "Hi-hat", 0)),
    ("strip-deesser", |rig| {
        let lead = StripRef::Channel(rig.ids.lead);
        rig.app.view_mut().select(lead);
        rig.app.view_mut().insert = Some(3);
        rig.open(Screen::Strip);
        true
    }),
    ("strip-geq", |rig| open_insert(rig, "Main", 0)),
    ("strip-limiter", |rig| open_insert(rig, "Main", 1)),
    ("strip-reverb", |rig| open_insert(rig, "Hall", 0)),
    ("strip-delay", |rig| open_insert(rig, "Delay", 0)),
    // A reverb with early reflections, a long bass decay and both wet
    // cuts: the display draws and names each.
    ("strip-reverb-shaped", |rig| {
        if !added(rig, FxKind::Reverb) {
            return false;
        }
        set_params(
            rig,
            FxKind::Reverb,
            &[
                ("early_percent", 60.0),
                ("bass_decay", 1.6),
                ("low_cut_hz", 120.0),
                ("high_cut_hz", 8_000.0),
            ],
        );
        rig.frames(2);
        true
    }),
    ("strip-character", |rig| {
        added(rig, FxKind::CharacterCompressor)
    }),
    ("strip-character-vca", |rig| character(rig, 0)),
    ("strip-character-vca-vu", |rig| character(rig, 1)),
    ("strip-character-bus", |rig| character(rig, 2)),
    ("strip-character-fet", |rig| character(rig, 3)),
    ("strip-character-opto", |rig| character(rig, 4)),
    ("strip-character-opto-tube", |rig| character(rig, 5)),
    ("strip-character-vari-mu", |rig| character(rig, 6)),
    ("strip-character-distortion", |rig| character(rig, 7)),
    ("strip-character-bypassed", |rig| {
        // The opto face with the effect bypassed: its lamp says so.
        character(rig, 4) && fx_state(rig, FxKind::CharacterCompressor, true, false)
    }),
    ("strip-character-disabled", |rig| {
        character(rig, 0) && fx_state(rig, FxKind::CharacterCompressor, false, true)
    }),
    ("strip-character-fet-auto", |rig| {
        // Auto release on, and an attack outside the FET model's range.
        if !character(rig, 3) {
            return false;
        }
        set_params(
            rig,
            FxKind::CharacterCompressor,
            &[("auto_release", 1.0), ("attack_ms", 10.0)],
        );
        rig.frames(3);
        true
    }),
    ("strip-character-opto-low", |rig| {
        // A low threshold: the opto's peak reduction knob turns up.
        if !character(rig, 4) {
            return false;
        }
        set_params(rig, FxKind::CharacterCompressor, &[("threshold_db", -42.0)]);
        rig.frames(3);
        true
    }),
    ("strip-geq-shaped", |rig| {
        // A graphic EQ with a shape: a low lift, a cut and an air boost.
        if !added(rig, FxKind::GraphicEq) {
            return false;
        }
        let sets: Vec<(&str, f32)> = (FxKind::GraphicEq.params().iter())
            .filter(|desc| desc.key.starts_with("gain_"))
            .enumerate()
            .map(|(band, desc)| {
                let band = u8::try_from(band).unwrap_or(u8::MAX);
                let at = f32::from(band);
                let db = match band {
                    0..=4 => 6.0 - 1.2 * at,
                    11..=14 => -4.0 - (at - 11.0).min(14.0 - at) * 2.5,
                    24..=30 => 1.5 * (at - 23.0) - 1.0,
                    _ => 0.0,
                };
                (desc.key, db)
            })
            .collect();
        set_params(rig, FxKind::GraphicEq, &sets);
        rig.frames(4);
        true
    }),
    ("strip-eq-view-access", |rig| {
        // A View client: the editor takes no input, and shows the truth.
        rig.fake.set_access(Access::View);
        rig.app.view_mut().insert = Some(1);
        rig.open(Screen::Strip);
        true
    }),
    ("strip-multiband-gr", |rig| {
        // Low band thresholds, so every band reduces the gain.
        if !added(rig, FxKind::Multiband) {
            return false;
        }
        let sets = [
            ("band1_threshold_db", -50.0),
            ("band2_threshold_db", -50.0),
            ("band3_threshold_db", -50.0),
            ("band4_threshold_db", -50.0),
        ];
        set_params(rig, FxKind::Multiband, &sets);
        rig.frames(6);
        true
    }),
    ("strip-dynamic-eq", |rig| added(rig, FxKind::DynamicEq)),
    ("strip-eq-band", |rig| added(rig, FxKind::EqBand)),
    ("strip-eq8", |rig| added(rig, FxKind::Eq8)),
    ("strip-eq12", |rig| added(rig, FxKind::Eq12)),
    ("strip-expander", |rig| added(rig, FxKind::Expander)),
    ("strip-dual-expander", |rig| {
        added(rig, FxKind::DualExpander)
    }),
    ("strip-transient", |rig| added(rig, FxKind::TransientShaper)),
    ("strip-rotary", |rig| added(rig, FxKind::Rotary)),
    ("strip-saturation", |rig| added(rig, FxKind::ToneSaturation)),
    ("strip-bass-enhancer", |rig| {
        added(rig, FxKind::BassEnhancer)
    }),
    ("strip-console-eq", |rig| added(rig, FxKind::ConsoleEq)),
    ("strip-multiband", |rig| added(rig, FxKind::Multiband)),
    ("strip-chorus", |rig| added(rig, FxKind::Chorus)),
    ("strip-pitch", |rig| added(rig, FxKind::PitchShift)),
    ("strip-gated-reverb", |rig| added(rig, FxKind::GatedReverb)),
    ("strip-flanger", |rig| added(rig, FxKind::Flanger)),
    ("strip-phaser", |rig| added(rig, FxKind::Phaser)),
    ("strip-vocal-tuner", |rig| added(rig, FxKind::VocalTuner)),
    ("strip-harmoniser", |rig| added(rig, FxKind::Harmoniser)),
    ("strip-amp-cab", |rig| added(rig, FxKind::AmpCab)),
    ("fx-picker", |rig| {
        let slot = InsertSlot {
            strip: StripRef::Channel(rig.ids.snare),
            index: 5,
        };
        rig.overlay(Screen::Strip, Overlay::FxPicker(slot));
        true
    }),
    ("meters", |rig| {
        rig.open(Screen::Meters);
        true
    }),
    ("meters-loudness", |rig| {
        rig.open(Screen::Meters);
        let at = Pos2::new(rig.size.x / 2.0, rig.size.y / 2.0);
        rig.scroll(at, Vec2::new(0.0, -4000.0));
        true
    }),
    ("patch-list", |rig| {
        rig.app.view_mut().patch.mode = PatchMode::List;
        rig.open(Screen::Patch);
        true
    }),
    ("patch-matrix", |rig| {
        let view = rig.app.view_mut();
        view.patch.mode = PatchMode::Matrix;
        view.patch.matrix.players_open = true;
        view.patch.matrix.recorder_open = true;
        rig.open(Screen::Patch);
        true
    }),
    ("patch-matrix-pick", |rig| {
        // A tap on a cross point: the selection bar waits for Apply.
        rig.app.view_mut().patch.mode = PatchMode::Matrix;
        rig.open(Screen::Patch);
        let column = (rig.texts.iter())
            .filter(|(text, _)| text == "3")
            .map(|(_, rect)| *rect)
            .min_by(|a, b| a.top().total_cmp(&b.top()));
        let row = column.and_then(|column| {
            (rig.texts.iter())
                .filter(|(_, rect)| rect.left() < 40.0 && rect.top() > column.bottom())
                .map(|(_, rect)| *rect)
                .min_by(|a, b| a.top().total_cmp(&b.top()))
        });
        let (Some(column), Some(row)) = (column, row) else {
            return false;
        };
        rig.click(Pos2::new(column.center().x, row.center().y));
        // The bar is under the grid.
        let at = Pos2::new(rig.size.x / 2.0, rig.size.y / 2.0);
        for _ in 0..20 {
            if (rig.find("Apply")).is_some_and(|pos| pos.y < rig.size.y - 140.0) {
                break;
            }
            rig.scroll(at, Vec2::new(0.0, -120.0));
        }
        rig.find("Apply").is_some()
    }),
    ("routing-why-silent", |rig| {
        rig.app.view_mut().patch.mode = PatchMode::Routing;
        rig.open(Screen::Patch);
        rig.click_text("Why is it silent?");
        true
    }),
    ("soundcheck-panel", |rig| {
        let view = rig.app.view_mut();
        view.patch.mode = PatchMode::List;
        view.patch.soundcheck = true;
        rig.open(Screen::Patch);
        true
    }),
    ("scenes", |rig| {
        rig.app.view_mut().scenes.tab = SceneTab::Scene;
        rig.open(Screen::Scenes);
        true
    }),
    ("scenes-scope", |rig| {
        rig.app.view_mut().scenes.tab = SceneTab::Scope;
        rig.open(Screen::Scenes);
        true
    }),
    ("scenes-safes", |rig| {
        let view = rig.app.view_mut();
        view.scenes.tab = SceneTab::Scope;
        view.scenes.scope = ScopeOf::Safes;
        rig.open(Screen::Scenes);
        true
    }),
    ("scenes-tools", |rig| {
        rig.app.view_mut().scenes.tab = SceneTab::Tools;
        rig.open(Screen::Scenes);
        true
    }),
    ("scenes-cue-lists", |rig| {
        let list = rig.ids.list;
        let view = rig.app.view_mut();
        view.scenes.tab = SceneTab::Lists;
        view.scenes.lists.editing = Some(list);
        rig.open(Screen::Scenes);
        true
    }),
    ("scenes-cue-move", |rig| {
        let list = rig.ids.list;
        let view = rig.app.view_mut();
        view.scenes.tab = SceneTab::Lists;
        view.scenes.lists.editing = Some(list);
        rig.open(Screen::Scenes);
        rig.click_text("Move to…")
    }),
    ("scenes-sends", |rig| {
        rig.app.view_mut().scenes.tab = SceneTab::Scene;
        rig.open(Screen::Scenes);
        // Down to the scene's MIDI and OSC sends and the OSC targets, in
        // the pane that holds the store form.
        let at = rig
            .find("Store the current mix")
            .unwrap_or(Pos2::new(rig.size.x * 0.7, rig.size.y / 2.0));
        for _ in 0..60 {
            if (rig.find("MIDI and OSC after recall")).is_some_and(|pos| pos.y < rig.size.y * 0.7) {
                break;
            }
            rig.scroll(at, Vec2::new(0.0, -50.0));
        }
        true
    }),
    ("scenes-action-picker", |rig| {
        rig.app.view_mut().scenes.tab = SceneTab::Scene;
        rig.open(Screen::Scenes);
        // The picker open on the first channel, so its states show.
        let first = (rig.app.session().mirror().show())
            .and_then(|show| show.channels.first())
            .map(|channel| lambda_model::StripRef::Channel(channel.id));
        let owner = first.map(lambda_ui::screens::softkeys::Owner::Strip);
        rig.app.view_mut().scenes.action_picker = Some(owner);
        rig.frames(4);
        // Down until the picker is at the top of the pane, under the tabs.
        let top = rig.find("Cue lists").map_or(0.0, |pos| pos.y) + 30.0;
        let at = rig
            .find("Store the current mix")
            .unwrap_or(Pos2::new(rig.size.x * 0.7, rig.size.y * 0.8));
        for _ in 0..80 {
            if (rig.find("Close the picker")).is_some_and(|pos| pos.y < top + 40.0) {
                break;
            }
            rig.scroll(at, Vec2::new(0.0, -30.0));
        }
        true
    }),
    // No banner: the most fader travel of a 1080p screen.
    ("mixer-no-banner", |rig| {
        rig.host.notices.clear();
        rig.open(Screen::Mixer);
        true
    }),
    // The processing block in its other states: Rack Tom with no EQ (its
    // Gate stays), Snare Bot with four inserts (`+2`), Kick In's Gate
    // bypassed and Snare Top's Compressor disabled. The Solo keys send
    // AFL, while Hi-hat is soloed PFL.
    ("mixer-inserts", |rig| {
        inserts(rig);
        rig.app.view_mut().solo_key = lambda_ui::screens::strip::SoloKey::Afl;
        rig.open(Screen::Mixer);
        true
    }),
    ("mixer-unprotected", |rig| {
        rig.fake.send_host(fixture::unprotected_report());
        rig.open(Screen::Mixer);
        true
    }),
    ("recorder", |rig| {
        rig.open(Screen::Recorder);
        true
    }),
    ("setup-show-running", |rig| {
        setup_page(rig, Page::RunningShow)
    }),
    ("setup-show-library", |rig| setup_page(rig, Page::Library)),
    ("setup-audio-devices", |rig| setup_page(rig, Page::Devices)),
    ("setup-audio-preamps", |rig| setup_page(rig, Page::Preamps)),
    ("setup-audio-drivers", |rig| setup_page(rig, Page::Drivers)),
    ("setup-control-midi", |rig| setup_page(rig, Page::Midi)),
    ("setup-control-surface", |rig| {
        setup_page(rig, Page::Surface)
    }),
    ("setup-control-osc", |rig| setup_page(rig, Page::Osc)),
    ("setup-engine-session", |rig| setup_page(rig, Page::Session)),
    ("setup-engine-plugins", |rig| setup_page(rig, Page::Plugins)),
    ("setup-engine-status", |rig| setup_page(rig, Page::Status)),
    ("setup-clients", |rig| setup_page(rig, Page::Clients)),
    // An armed two-step guard: the first tap on Remove from show.
    ("guard-armed", |rig| {
        setup_page(rig, Page::Preamps);
        rig.click_text("Remove from show");
        true
    }),
    // The number pad over a Setup page: a tap on PTP priority 1's value.
    ("pad-setup", |rig| {
        setup_page(rig, Page::Devices);
        rig.tap_text("250") && rig.tap_keys(&["1", "2"])
    }),
    // A stepper row after a tap on +: the change waits for Apply.
    ("stepper-row", |rig| {
        setup_page(rig, Page::Devices);
        rig.tap_text("+")
    }),
    // The number pad over the touch-and-slide fader of a knob: a tap on
    // its reading, then -, 1 and 2.
    ("pad-knob", |rig| {
        rig.app.view_mut().insert = Some(2);
        rig.open(Screen::Strip);
        let Some(name) = rig.find("Threshold") else {
            return false;
        };
        rig.tap(name + Vec2::new(0.0, 30.0));
        rig.tap_text("-18.0") && rig.tap_keys(&["\u{2212}", "1", "2"])
    }),
    // The pairing code on Connect, typed on the number pad.
    ("pad-pairing", |rig| {
        rig.open(Screen::Connect);
        rig.tap_text("six digits") && rig.tap_keys(&["4", "8", "2"])
    }),
    // The lock with a PIN: two digits in.
    ("lock-pin", |rig| {
        let surface = &mut rig.app.view_mut().surface;
        surface.draft = "1234".into();
        surface.lock();
        rig.open(Screen::Mixer);
        rig.tap_keys(&["1", "2"])
    }),
    // Set a PIN in the Screen panel: the PIN pad, two digits in.
    ("screen-set-pin", |rig| {
        rig.open(Screen::Mixer);
        rig.tap_text("Screen") && rig.tap_text("Set a PIN…") && rig.tap_keys(&["5", "8"])
    }),
    // The on-screen keyboard under a Setup text field that took a touch.
    ("keyboard-setup", |rig| {
        setup_page(rig, Page::Devices);
        rig.tap_text("192.168.10.2/24")
    }),
    // The keyboard with a rename popover: Rename, then a touch on the
    // field, then Shift.
    ("keyboard-rename", |rig| {
        let lead = StripRef::Channel(rig.ids.lead);
        rig.overlay(Screen::Mixer, Overlay::StripSettings(lead));
        if !rig.tap_text("Rename") {
            return false;
        }
        let Some(field) = rig.find("Lead Vox") else {
            return false;
        };
        rig.tap(field);
        rig.tap_text("Shift")
    }),
    // The keyboard's digits and signs.
    ("keyboard-symbols", |rig| {
        setup_page(rig, Page::Devices);
        rig.tap_text("192.168.10.2/24") && rig.tap_text("123")
    }),
    // A press on a disabled control says why: Import… with no file link.
    ("reason-shown", |rig| {
        setup_page(rig, Page::Library);
        rig.click_text("Import…");
        true
    }),
    // The Screen panel of the top bar, over the mixer.
    ("screen-panel", |rig| {
        rig.open(Screen::Mixer);
        rig.click_text("Screen");
        rig.frames(3);
        true
    }),
    ("popover-monitor", |rig| {
        rig.overlay(Screen::Mixer, Overlay::Monitor);
        true
    }),
    ("popover-automix", |rig| {
        let group = Some(rig.ids.automix);
        rig.overlay(Screen::Mixer, Overlay::Automix(group));
        true
    }),
    ("popover-gang", |rig| {
        let gang = rig.ids.gang;
        rig.overlay(Screen::Mixer, Overlay::Gang(gang));
        true
    }),
    ("popover-preamp", |rig| {
        let kick = rig.ids.kick;
        rig.overlay(Screen::Mixer, Overlay::Preamp(kick));
        true
    }),
    ("popover-strip-settings", |rig| {
        let lead = StripRef::Channel(rig.ids.lead);
        rig.overlay(Screen::Mixer, Overlay::StripSettings(lead));
        true
    }),
    ("popover-soft-keys", |rig| {
        rig.overlay(Screen::Mixer, Overlay::SoftKeys);
        true
    }),
    ("pairing-prompt", |rig| {
        rig.host.pairing = Some(PairingRequest {
            name: "Drummer phone".into(),
            code: "482 913".into(),
            expires_in: std::time::Duration::from_secs(252),
            access: Access::View,
        });
        rig.open(Screen::Mixer);
        true
    }),
    ("connect", |rig| {
        rig.open(Screen::Connect);
        true
    }),
    ("lock", |rig| {
        rig.app.view_mut().surface.lock();
        rig.open(Screen::Mixer);
        true
    }),
    ("recovery-banner", |rig| {
        rig.fake
            .send_host(fixture::host_report(Some(fixture::recovery())));
        rig.open(Screen::Mixer);
        true
    }),
    ("personal-mix", |rig| {
        let mon = rig.ids.mon;
        rig.fake.set_access(Access::Mix(vec![mon]));
        rig.open(Screen::Mixer);
        true
    }),
    ("personal-mix-states", |rig| {
        // The engine's states that a mix client must not see.
        warnings(rig);
        let mon = rig.ids.mon;
        rig.fake.set_access(Access::Mix(vec![mon]));
        rig.open(Screen::Mixer);
        true
    }),
    ("personal-mix-groups", |rig| {
        let mon = rig.ids.mon;
        rig.fake.set_access(Access::Mix(vec![mon]));
        let ids = &rig.ids;
        rig.app.view_mut().personal.groups = vec![
            SendGroup {
                name: "Drums".into(),
                members: [ids.kick, ids.snare].map(StripRef::Channel).to_vec(),
            },
            SendGroup {
                name: "Me".into(),
                members: vec![StripRef::Channel(ids.lead)],
            },
        ];
        rig.open(Screen::Mixer);
        true
    }),
    ("personal-mix-groups-editor", |rig| {
        let mon = rig.ids.mon;
        rig.fake.set_access(Access::Mix(vec![mon]));
        let ids = &rig.ids;
        let personal = &mut rig.app.view_mut().personal;
        personal.groups = vec![SendGroup {
            name: "Drums".into(),
            members: [ids.kick, ids.snare].map(StripRef::Channel).to_vec(),
        }];
        personal.editing = Some(0);
        rig.open(Screen::Mixer);
        rig.click_text("Groups…")
    }),
    ("switches", |rig| {
        rig.sheet = true;
        rig.frames(3);
        true
    }),
];

/// Every kind of switch in its states, in rows over the app: off, on,
/// unavailable off and unavailable on; then a send's On under a strip's
/// Mute, as they stand on a strip.
fn switches(ctx: &egui::Context) {
    use lambda_ui::theme::Token;
    use lambda_ui::theme::widgets::{segmented, text, toggle};
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("switches"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.painter().rect_filled(screen, 0.0, Token::Base.color());
            ui.set_min_size(screen.size());
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    let kinds = [
                        ("On", Token::Text),
                        ("Mute", Token::Warn),
                        ("Solo", Token::Info),
                        ("Aux 1", Token::Accent),
                        ("Bypass", Token::Fault),
                    ];
                    for (label, lit) in kinds {
                        ui.horizontal(|ui| {
                            for (enabled, on) in
                                [(true, false), (true, true), (false, false), (false, true)]
                            {
                                toggle(ui, label, enabled, on, lit, Some(64.0));
                            }
                        });
                    }
                    for (labels, lit) in [
                        (["Pre", "Post"], Token::Accent),
                        (["A", "B"], Token::Accent),
                    ] {
                        ui.horizontal(|ui| {
                            for (enabled, picked) in [(true, 0), (true, 1), (false, 0), (false, 1)]
                            {
                                segmented(ui, labels, picked, enabled, lit, Some(64.0));
                            }
                        });
                    }
                    for enabled in [true, false] {
                        lambda_ui::theme::widgets::choice(
                            ui,
                            &["Cut", "500 ms", "1.0 s", "2.0 s"],
                            Some(1),
                            enabled,
                        );
                    }
                    ui.add_space(12.0);
                    text(
                        ui,
                        "On a strip: Mute, then a send's On",
                        lambda_ui::theme::Role::Label,
                        Token::Dim,
                    );
                    ui.horizontal(|ui| {
                        for (mute, send) in
                            [(false, false), (true, false), (false, true), (true, true)]
                        {
                            ui.vertical(|ui| {
                                toggle(ui, "Mute", true, mute, Token::Warn, Some(64.0));
                                toggle(ui, "On", true, send, Token::Text, Some(64.0));
                            });
                        }
                    });
                });
            });
        });
}

/// The busiest state of the top bar: a mix, solo in place (in the fixture),
/// the generator on, the virtual soundcheck and a take that runs.
fn warnings(rig: &mut Rig) {
    let mon = StripRef::Bus(rig.ids.mon);
    rig.app.view_mut().toggle_mix(mon);
    rig.fake
        .commit(lambda_model::Change::Sets(vec![lambda_model::ParamSet {
            target: lambda_model::ParamRef::Generator(lambda_model::GeneratorParam::On),
            value: lambda_model::ParamValue::Switch(true),
            ramp: None,
        }]));
    let shown = rig.fake.show().soundcheck_preview();
    let _ = (rig.app.session_mut()).request(lambda_protocol::Request::Soundcheck(true, shown));
    rig.open(Screen::Mixer);
}

/// Changes the inserts of the screens show for `mixer-inserts`: Rack Tom
/// loses its EQ, Snare Bot gets a Gate, a Compressor and a Delay, Kick
/// In's Gate is bypassed and Snare Top's Compressor is disabled.
fn inserts(rig: &mut Rig) {
    use lambda_model::{Change, Edit, FxInstance, ParamRef, ParamSet, ParamValue};
    let show = rig.fake.show();
    let channel = |name: &str| show.channels.iter().find(|channel| channel.name == name);
    let fx_of = |name: &str, kind: FxKind| {
        let channel = channel(name)?;
        (channel.inserts.iter().flatten())
            .find(|id| show.fx(**id).is_ok_and(|fx| fx.kind == kind))
            .copied()
    };
    let mut edits = Vec::new();
    if let Some(eq) = fx_of("Rack Tom", FxKind::Eq4) {
        edits.push(Edit::RemoveFx(eq));
    }
    if let Some(snare) = channel("Snare Bot") {
        let kinds = [FxKind::Gate, FxKind::Compressor, FxKind::Delay];
        for (n, (kind, index)) in (0u128..).zip(kinds.into_iter().zip(1u8..)) {
            let id = lambda_model::FxId(uuid::Uuid::from_u128(0xF00 + n));
            edits.push(Edit::CreateFx {
                fx: FxInstance::new(id, kind, snare.width),
                slot: InsertSlot {
                    strip: StripRef::Channel(snare.id),
                    index,
                },
            });
        }
    }
    if let Some(comp) = fx_of("Snare Top", FxKind::Compressor) {
        edits.push(Edit::SetFxDisabled {
            fx: comp,
            disabled: true,
        });
    }
    rig.fake.commit(Change::Edits(edits));
    if let Some(gate) = fx_of("Kick In", FxKind::Gate) {
        rig.fake.commit(Change::Sets(vec![ParamSet {
            target: ParamRef::FxBypass(gate),
            value: ParamValue::Switch(true),
            ramp: None,
        }]));
    }
}

/// `section` of Setup, scrolled down by `page` window heights. Clients
/// opens the remote clients.
fn setup_page(rig: &mut Rig, page: Page) -> bool {
    let view = rig.app.view_mut();
    view.setup.section = page.section();
    view.setup.page = Some(page);
    rig.open(Screen::Setup);
    if page == Page::Clients {
        rig.click_text("Show remote clients");
    }
    true
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().unwrap_or_else(|| "target/screens".into()));
    let filter = args.next().unwrap_or_default();
    // An optional third argument: the sizes to render, comma-separated
    // parts of their names (`1080p-100,1080p-85`).
    let size_filter = args.next();
    let in_sizes = |variant: &Variant| {
        size_filter.as_deref().is_none_or(|wanted| {
            wanted
                .split(',')
                .any(|part| !part.is_empty() && variant.name.contains(part))
        })
    };
    for variant in VARIANTS.iter().filter(|variant| in_sizes(variant)) {
        let dir = out.join(variant.name);
        if let Err(error) = std::fs::create_dir_all(&dir) {
            eprintln!("cannot make {}: {error}", dir.display());
            return;
        }
        for (name, shot) in SHOTS {
            if !name.contains(filter.as_str()) && !variant.name.contains(filter.as_str()) {
                continue;
            }
            let mut rig = Rig::new(variant);
            if !shot(&mut rig) {
                continue;
            }
            let path = dir.join(format!("{name}.png"));
            match rig.save(&path) {
                Ok(()) => println!("{}", path.display()),
                Err(error) => eprintln!("cannot write {}: {error}", path.display()),
            }
            // The fader travel of the first column of a mixer picture.
            if name.starts_with("mixer") {
                rig.ctx.enable_accesskit();
                rig.frames(1);
                if let Some(fader) = rig
                    .faders
                    .iter()
                    .min_by(|a, b| a.left().total_cmp(&b.left()))
                {
                    println!("  fader travel {} px", fader.height());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a 1080p screen at 100 % and 85 %, the 40-channel show with its soft keys, a
    /// take, every safety state and both protection limits on: every strip
    /// fader and every send fader has at least 250 points of track, on the
    /// Mixer, in a mix and in a mix into an LCR bus, and the layout holds
    /// from frame to frame. Out of a mix a 1080p screen folds nothing.
    #[test]
    fn every_fader_has_250_points() {
        let mut found = Vec::new();
        let sizes = [
            ((1920.0, 1080.0), DisplayScale::X100),
            ((1920.0, 1080.0), DisplayScale::X85),
        ];
        let modes = [(false, false), (true, false), (true, true)];
        for (((width, height), scale), (mix, lcr)) in sizes
            .into_iter()
            .flat_map(|size| modes.into_iter().map(move |mode| (size, mode)))
        {
            let variant = Variant {
                name: "fader",
                window: Vec2::new(width, height),
                scale,
            };
            let mut rig = Rig::new(&variant);
            rig.ctx.enable_accesskit();
            warnings(&mut rig);
            rig.fake
                .commit(lambda_model::Change::Sets(vec![lambda_model::ParamSet {
                    target: lambda_model::ParamRef::Talkback(lambda_model::TalkbackParam::On),
                    value: lambda_model::ParamValue::Switch(true),
                    ramp: None,
                }]));
            rig.fake.send_host(fixture::unprotected_report());
            if lcr {
                // The first mix bus whose outputs have room for three
                // channels becomes LCR, and is the mix.
                let show = rig.fake.show();
                let change = (show.buses.iter())
                    .filter(|bus| bus.preset == lambda_model::BusPreset::Aux)
                    .map(|bus| {
                        let format = lambda_model::BusFormat::Lcr;
                        let edit = lambda_model::Edit::SetBusFormat {
                            bus: bus.id,
                            format,
                        };
                        (bus.id, lambda_model::Change::Edits(vec![edit]))
                    })
                    .find(|(_, change)| show.clone().apply_change(change).is_ok());
                let (bus, change) = change.expect("a mix bus can be LCR");
                rig.fake.commit(change);
                rig.app.view_mut().mix = Some(StripRef::Bus(bus));
            }
            if !mix {
                rig.app.view_mut().mix = None;
            }
            rig.frames(4);
            let place = format!(
                "{width} × {height} at {}, mix {mix}, LCR {lcr}",
                scale.word()
            );
            assert!(!rig.faders.is_empty(), "{place}: the mixer has faders");
            let before = rig.faders.clone();
            rig.frames(3);
            assert_eq!(before, rig.faders, "{place}: the layout holds");
            // Out of a mix nothing folds: the processing block shows.
            if !mix {
                assert!(rig.find("+ FX").is_some(), "{place}: nothing folds");
            }
            // The rightmost fader is the cue column's level, not a strip's.
            let cue = (rig.faders.iter().map(egui::Rect::left)).fold(f32::MIN, f32::max);
            for fader in rig.faders.iter().filter(|fader| fader.left() < cue) {
                if fader.height() < 250.0 {
                    found.push(format!(
                        "{place}: a fader at x {} has {}",
                        fader.left(),
                        fader.height()
                    ));
                }
            }
        }
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// On a 1080p screen at 100 % and 85 %, no source row of the show
    /// (ganged strips on source B among them) reads only "…"; at 100 % both
    /// ganged strips (6 and 7, gang "Toms", on source B) keep their gang
    /// mark and say B.
    #[test]
    fn no_input_chip_reads_only_an_ellipsis() {
        for variant in &VARIANTS {
            let mut rig = Rig::new(variant);
            warnings(&mut rig);
            // Out of the mix: a mix folds the source rows.
            rig.app.view_mut().mix = None;
            rig.frames(2);
            assert!(
                rig.find("…").is_none(),
                "{}: a chip reads \"…\"",
                variant.name
            );
            if variant.name == "1080p-100" {
                // The gang mark is in the head, over the first Mute.
                let mute = rig.find("Mute").map_or(0.0, |at| at.y);
                let row = |rect: &Rect| rect.center().y < mute;
                let marks: Vec<Rect> = (rig.texts.iter())
                    .filter(|(text, rect)| (text == "G" || text == "Toms") && row(rect))
                    .map(|(_, rect)| *rect)
                    .collect();
                assert_eq!(
                    marks.len(),
                    2,
                    "{}: every ganged strip has its mark",
                    variant.name
                );
                // Both are on source B and say it in their source row, in
                // the column of their mark.
                for mark in &marks {
                    let says_b = (rig.texts.iter()).any(|(text, rect)| {
                        row(rect)
                            && rect.right() < mark.right()
                            && rect.left() > mark.right() - 120.0
                            && text.ends_with('B')
                    });
                    assert!(says_b, "{}: the strip at {mark:?} says B", variant.name);
                }
            }
        }
    }

    /// No page of Setup scrolls with the fixture on a 1080p screen at 100 %
    /// or 85 %: a wheel over the first card's title moves nothing. A page
    /// with more than the fixture scrolls inside its own sub-tab.
    #[test]
    fn no_setup_page_scrolls() {
        let mut found = Vec::new();
        let pages = (SHOTS.iter()).filter(|(name, _)| name.starts_with("setup-"));
        for (name, shot) in pages {
            for variant in &VARIANTS {
                let mut rig = Rig::new(variant);
                if !shot(&mut rig) {
                    continue;
                }
                // The topmost text right of the rail and under the sub-tabs:
                // the first card's title.
                let tabs = rig.find("Show").map_or(0.0, |at| at.y) + 40.0;
                let title = |rig: &Rig| {
                    (rig.texts.iter())
                        .filter(|(_, rect)| rect.left() > 200.0 && rect.top() > tabs)
                        .min_by(|a, b| a.1.top().total_cmp(&b.1.top()))
                        .map(|(text, rect)| (text.clone(), *rect))
                };
                let Some(before) = title(&rig) else {
                    found.push(format!("{} {name}: no card", variant.name));
                    continue;
                };
                rig.scroll(before.1.center(), Vec2::new(0.0, -2_000.0));
                if title(&rig) != Some(before) {
                    found.push(format!("{} {name} scrolls", variant.name));
                }
            }
        }
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// No effect editor of the screens show scrolls on a 1080p screen at
    /// 100 % or 85 %: a wheel over the editor's title
    /// moves nothing, as its graph takes the room that its controls leave.
    /// The input cards are no effect editors.
    #[test]
    fn no_effect_editor_scrolls() {
        let mut found = Vec::new();
        let editors = (SHOTS.iter()).filter(|(name, _)| {
            name.starts_with("strip-")
                && ![
                    "strip-input",
                    "strip-preamp",
                    "strip-preamp-model",
                    "strip-bus",
                ]
                .contains(name)
        });
        for (name, shot) in editors {
            for variant in &VARIANTS {
                let mut rig = Rig::new(variant);
                if !shot(&mut rig) {
                    continue;
                }
                // The editor's subtitle, such as "Insert 3 · Snare Top".
                let title = |rig: &Rig| {
                    (rig.texts.iter())
                        .find(|(text, _)| text.starts_with("Insert ") && text.contains(" · "))
                        .map(|(_, rect)| *rect)
                };
                let Some(before) = title(&rig) else {
                    found.push(format!("{} {name}: no title", variant.name));
                    continue;
                };
                rig.scroll(before.center(), Vec2::new(0.0, -2_000.0));
                if title(&rig) != Some(before) {
                    found.push(format!("{} {name} scrolls", variant.name));
                }
            }
        }
        assert!(found.is_empty(), "{}", found.join("\n"));
    }
}
