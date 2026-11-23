//! A headless UI for the tests: the whole app on an `egui::Context`
//! without a window, against the fake engine, and helpers that find what
//! it painted.

use std::collections::HashMap;

use egui::{Event, ImageData, Pos2, RawInput, Rect, Shape, Vec2};
use lambda_model::{Change, Edit};
use lambda_ui::{FakeLink, HostAction, HostState, LambdaApp, Screen};

use super::{FakeConnector, FakeNetwork};

/// A headless UI: a context, the app, a clock, the modifiers held, the
/// host state and the last action that the app asked of the host.
pub struct Harness {
    pub ctx: egui::Context,
    pub app: LambdaApp,
    pub time: f64,
    pub modifiers: egui::Modifiers,
    pub host: HostState,
    pub action: Option<HostAction>,
    /// The images (not text) that the last frame painted: their texture
    /// and rectangle.
    pub images: Vec<(egui::TextureId, Rect)>,
    /// Top-left RGB pixel of each uploaded color texture.
    pub textures: HashMap<egui::TextureId, [u8; 3]>,
    /// Files that the operator drops on the window in the next frame.
    pub dropped: Vec<egui::DroppedFile>,
}

/// One painted line of text and where it is.
pub struct Painted {
    pub text: String,
    pub rect: Rect,
}

impl Harness {
    pub fn new(fake: &FakeLink) -> Self {
        let ctx = egui::Context::default();
        let app = LambdaApp::new(&ctx, Box::new(fake.clone()), None);
        Self {
            ctx,
            app,
            time: 0.0,
            modifiers: egui::Modifiers::NONE,
            host: HostState::default(),
            action: None,
            images: Vec::new(),
            textures: HashMap::new(),
            dropped: Vec::new(),
        }
    }

    /// The app as the desktop app makes it: with the Network and Connect
    /// screens.
    pub fn desktop(fake: &FakeLink) -> Self {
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
    pub fn open(&mut self, screen: Screen) -> Vec<Painted> {
        self.app.view_mut().screen = screen;
        self.frames(3)
    }

    /// Clicks `text` in the row that `row` names, then runs frames.
    pub fn click_in_row(&mut self, row: &str, text: &str) -> Vec<Painted> {
        let painted = self.frames(1);
        self.click(in_row(&painted, row, text));
        self.frames(2)
    }

    /// Clicks the first painted `text`, then runs frames.
    pub fn click_text(&mut self, text: &str) -> Vec<Painted> {
        let painted = self.frames(1);
        self.click(find(&painted, text).center());
        self.frames(2)
    }

    /// Runs one frame with `events`. Returns every text that it painted.
    pub fn frame(&mut self, events: Vec<Event>) -> Vec<Painted> {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 920.0))),
            time: Some(self.time),
            modifiers: self.modifiers,
            events,
            dropped_files: std::mem::take(&mut self.dropped),
            ..RawInput::default()
        };
        let output = self.ctx.run_ui(input, |ui| {
            if let Some(action) = self.app.frame_with_host(ui, &self.host) {
                self.action = Some(action);
            }
        });
        for (id, delta) in &output.textures_delta.set {
            let ImageData::Color(image) = &delta.image;
            if let Some(pixel) = image.pixels.first()
                && delta.pos.is_none_or(|pos| pos == [0, 0])
            {
                self.textures.insert(*id, [pixel.r(), pixel.g(), pixel.b()]);
            }
        }
        for id in &output.textures_delta.free {
            self.textures.remove(id);
        }
        let mut painted = Vec::new();
        self.images.clear();
        for clipped in output.shapes {
            collect(&clipped.shape, &mut painted);
            if let Shape::Mesh(mesh) = &clipped.shape
                && mesh.texture_id != egui::TextureId::default()
            {
                let rect = (mesh.vertices.iter()).fold(Rect::NOTHING, |rect, vertex| {
                    rect.union(Rect::from_min_max(vertex.pos, vertex.pos))
                });
                self.images.push((mesh.texture_id, rect));
            }
        }
        painted
    }

    pub fn frames(&mut self, count: usize) -> Vec<Painted> {
        (0..count)
            .map(|_| self.frame(Vec::new()))
            .last()
            .unwrap_or_default()
    }

    /// Drags from `from` to `to` over `steps` frames of pointer moves,
    /// then releases. The button stays down until [`Self::release`] when
    /// `hold`.
    pub fn drag(&mut self, from: Pos2, to: Pos2, steps: u16, hold: bool) {
        let modifiers = self.modifiers;
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        }]);
        for step in 1..=steps {
            let pos = from + (to - from) * f32::from(step) / f32::from(steps);
            self.frame(vec![Event::PointerMoved(pos)]);
        }
        if !hold {
            self.release(to);
        }
    }

    /// Releases the pointer button at `pos`.
    pub fn release(&mut self, pos: Pos2) {
        self.frame(vec![Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: self.modifiers,
        }]);
    }

    /// Presses and releases `key` with the modifiers held, in one frame
    /// each, then runs a frame.
    pub fn key(&mut self, key: egui::Key) -> Vec<Painted> {
        let modifiers = self.modifiers;
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        self.frames(1)
    }

    /// Types `text` into the focused field, then runs a frame.
    pub fn type_text(&mut self, text: &str) -> Vec<Painted> {
        self.frame(vec![Event::Text(text.to_owned())]);
        self.frames(1)
    }

    /// Two clicks at `pos`, close enough in time for a double-click, then
    /// frames.
    pub fn double_click(&mut self, pos: Pos2) -> Vec<Painted> {
        self.click(pos);
        self.click(pos);
        self.frames(2)
    }

    /// Clicks at `pos`: move, press, release.
    pub fn click(&mut self, pos: Pos2) {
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

    /// Scrolls at `pos` by `delta` points, then runs frames.
    pub fn scroll(&mut self, pos: Pos2, delta: Vec2) -> Vec<Painted> {
        let modifiers = self.modifiers;
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            phase: egui::TouchPhase::Move,
            modifiers,
        }]);
        self.frames(2)
    }
}

pub fn collect(shape: &Shape, out: &mut Vec<Painted>) {
    match shape {
        Shape::Text(text) => out.push(Painted {
            text: text.galley.job.text.clone(),
            rect: text.galley.rect.translate(text.pos.to_vec2()),
        }),
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
        _ => {}
    }
}

pub fn contains(painted: &[Painted], needle: &str) -> bool {
    painted.iter().any(|line| line.text.contains(needle))
}

/// The rectangle of the first painted line that is exactly `text`, top to
/// bottom, left to right.
pub fn find(painted: &[Painted], text: &str) -> Rect {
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
pub fn in_row(painted: &[Painted], row: &str, text: &str) -> Pos2 {
    let y = find(painted, row).center().y;
    painted
        .iter()
        .filter(|line| line.text == text && (line.rect.center().y - y).abs() < 4.0)
        .map(|line| line.rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap_or_else(|| panic!("no {text:?} in the row of {row:?}"))
}

/// True if some painted line is exactly `text`.
pub fn shows(painted: &[Painted], text: &str) -> bool {
    painted.iter().any(|line| line.text == text)
}

/// The last committed transaction of the fake.
pub fn last_edits(fake: &FakeLink) -> Vec<Edit> {
    match fake.history().last().map(|delta| &delta.change) {
        Some(Change::Edits(edits)) => edits.clone(),
        other => panic!("the last change is not a transaction: {other:?}"),
    }
}
