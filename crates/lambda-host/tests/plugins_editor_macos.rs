//! The streamed editor on macOS, with Superposition's real supervisor and
//! worker: the worker opens the editor in a window that stays off the
//! desktop, pictures it into the host's window stream, and takes input
//! from it (architecture section 8.9, "Streamed editors").
//!
//! The tests drive the supervisor's `RackHost` directly, with no engine and
//! no audio device. They open one test plug-in each; the editor opens
//! hidden, and the test closes it and stops its worker at the end, also
//! when it fails. They need the helpers that are built with the hidden
//! editor (`LAMBDA_PLUGIN_HELPERS`) and:
//!
//! - `a_hidden_vstgui_editor_is_pictured_and_takes_a_drag`: the VST3
//!   SDK's `again.vst3` in `~/Library/Audio/Plug-Ins/VST3` (VSTGUI, drawn
//!   with Core Graphics). No window shows on the desktop.
//! - `an_opengl_editor_goes_to_the_engines_screen`: `ZamComp.vst3` of
//!   `LAMBDA_TEST_VST3` (`nix develop .#plugins`), drawn with OpenGL. Its
//!   window shows on the screen (its toolkit shows it, and the fallback
//!   does): run it only on a machine that nobody uses.
//!
//! The supervisor scans only a folder with that one plug-in.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::control::ClientId;
use lambda_engine::plan::BlockFrames;
use lambda_engine::rack::{RackHost, RackLane, RackSpec};
use lambda_host::plugins::{PluginHost, Plugins, StreamHandle, SupervisorConfig};
use lambda_model::{ChannelId, FxId, FxInstance, PluginPlatform, SampleRate, StripRef, Width};
use lambda_protocol::{
    EditorButton, EditorInput, EditorState, Picture, PluginRequest, RequestId, Response,
};

/// Long enough for a scan, a worker start or a window.
const EVENT: Duration = Duration::from_secs(30);

/// The client that watches and holds the editor.
const CLIENT: ClientId = ClientId(1);

/// The editor of one plug-in, open hidden in its worker. Dropping it closes
/// the editor and stops the worker and the supervisor, also after a
/// failed assertion.
struct Open {
    handle: Plugins,
    fx: FxId,
    lane: Option<Box<dyn RackLane>>,
    host: Option<PluginHost>,
    data: PathBuf,
    next: u32,
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = self.handle.editor(self.fx, false);
        drop(self.lane.take());
        drop(self.host.take());
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

impl Open {
    /// Scans a folder with the plug-in `bundle` only, opens a rack with its
    /// class whose name starts with `name`, and opens its editor.
    fn new(bundle: &Path, name: &str) -> Self {
        let data = std::env::temp_dir().join(format!("lambda-hidden-{}", uuid::Uuid::now_v7()));
        let folder = data.join("vst3");
        let dir = data.join("plugins");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(bundle, folder.join(bundle.file_name().unwrap())).unwrap();
        let host = PluginHost::start(SupervisorConfig {
            helpers: var("LAMBDA_PLUGIN_HELPERS"),
            folders: Some(vec![folder]),
            dir,
            window_cap: None,
        })
        .unwrap();
        let mut handle = host.handle();
        let mut open = Self {
            handle: handle.clone(),
            fx: FxId::generate(),
            lane: None,
            host: Some(host),
            data,
            next: 1,
        };
        wait("the plug-in scan", || handle.scanned().then_some(()));
        let catalog = handle.catalog();
        let plugin = (catalog.iter())
            .find(|plugin| {
                plugin.name.starts_with(name) && plugin.platform == PluginPlatform::Native
            })
            .unwrap_or_else(|| {
                let names: Vec<&str> = catalog.iter().map(|plugin| plugin.name.as_str()).collect();
                panic!(
                    "no {name} in the catalogue {names:?}; notes {:?}",
                    handle.notes(0)
                )
            })
            .clone();
        let fx = FxInstance::plugin(open.fx, Width::Mono, plugin);
        let spec = RackSpec {
            strip: StripRef::Channel(ChannelId::generate()),
            width: Width::Mono,
            rate: SampleRate::Hz48000,
            block: BlockFrames::new(128).unwrap(),
            window: Duration::from_millis(1),
            runtime: lambda_engine::rack::RackRuntime::LINUX,
            plugins: vec![fx],
        };
        open.lane = Some(handle.open(&spec));
        let id = open.fx;
        wait("the live parameters", || {
            (handle.live(id, 0)).filter(|(live, _)| live.params && live.editor != EditorState::None)
        });
        assert!(open.stream().is_some(), "no stream: {:?}", handle.notes(0));
        // One open: the hidden worker does not show or focus the window.
        assert!(handle.editor(id, true));
        wait("the open editor", || {
            (handle.live(id, u64::MAX)).filter(|(live, _)| live.editor == EditorState::Open)
        });
        open.stream().unwrap().hold(CLIENT, id);
        open
    }

    fn stream(&self) -> Option<&StreamHandle> {
        self.handle.stream()
    }

    /// The answer to a request of [`CLIENT`], within `timeout`.
    fn ask(&mut self, request: PluginRequest, timeout: Duration) -> Option<Response> {
        let id = RequestId(self.next);
        self.next += 1;
        let stream = self.stream().unwrap().clone();
        stream.request(CLIENT, id, request);
        let deadline = Instant::now() + timeout;
        loop {
            if let Some((_, _, response)) = (stream.take().into_iter())
                .find(|(client, asked, _)| *client == CLIENT && *asked == id)
            {
                return Some(response);
            }
            if Instant::now() > deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn picture(&mut self, full: bool, timeout: Duration) -> Option<Picture> {
        let fx = self.fx;
        match self.ask(PluginRequest::Picture { fx, full }, timeout)? {
            Response::Picture(picture) => Some(*picture),
            other => panic!("not a picture: {other:?}"),
        }
    }

    /// The editor's whole picture, then its changes until it is drawn (not
    /// one flat colour). Returns the editor window, or `None` when it stays
    /// flat.
    fn drawn(&mut self) -> Option<lambda_protocol::PictureWindow> {
        let notes = self.handle.notes(0);
        let full =
            (self.picture(true, EVENT)).unwrap_or_else(|| panic!("no picture; notes {notes:?}"));
        let editor = full.windows[0];
        eprintln!("editor window: {} x {}", editor.width, editor.height);
        assert!(editor.width > 50 && editor.height > 50, "{editor:?}");
        let mut rgb = vec![0; usize::from(editor.width) * usize::from(editor.height) * 3];
        paint(&mut rgb, &full);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !flat_free(&rgb) {
            if Instant::now() > deadline {
                return None;
            }
            if let Some(change) = self.picture(false, Duration::from_secs(1)) {
                paint(&mut rgb, &change);
            }
        }
        Some(editor)
    }

    fn input(&mut self, input: EditorInput) {
        let fx = self.fx;
        assert_eq!(
            self.ask(PluginRequest::Input(fx, input), EVENT),
            Some(Response::Done)
        );
    }

    /// Drags up and to the right from points of a grid over the editor
    /// until a control moves: the parameter edit that the worker reports.
    fn drag_until_an_edit(&mut self, editor: lambda_protocol::PictureWindow) -> Option<f32> {
        let (width, height) = (
            i16::try_from(editor.width).unwrap(),
            i16::try_from(editor.height).unwrap(),
        );
        for row in [3, 4, 2, 5, 1] {
            for column in 1..12 {
                let (x, y) = (width * column / 12, height * row / 6);
                self.input(EditorInput::Move { x, y });
                let button = |x, y, pressed| EditorInput::Button {
                    x,
                    y,
                    button: EditorButton::Left,
                    pressed,
                };
                self.input(button(x, y, true));
                for step in 1..=6 {
                    thread::sleep(Duration::from_millis(30));
                    self.input(EditorInput::Move {
                        x: x + step * 10,
                        y: y - step * 10,
                    });
                }
                self.input(button(x + 60, y - 60, false));
                thread::sleep(Duration::from_millis(300));
                let news = self.handle.take_news();
                if let Some((_, value)) = (news.values.iter())
                    .find(|(fx, _, _)| *fx == self.fx)
                    .map(|(_, param, value)| (*param, *value))
                {
                    eprintln!("a drag at ({x}, {y}) set a parameter to {value}");
                    return Some(value);
                }
            }
        }
        None
    }
}

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set"))
        .into()
}

fn wait<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + EVENT;
    loop {
        if let Some(value) = ready() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Paints the editor window's rectangles of `picture` into `rgb`, the
/// window's RGB pixels.
fn paint(rgb: &mut [u8], picture: &Picture) {
    let editor = picture.windows[0];
    let stride = usize::from(editor.width) * 3;
    for rect in picture.rects.iter().filter(|rect| rect.window == editor.id) {
        let data = miniz_oxide::inflate::decompress_to_vec(&rect.pixels).unwrap();
        let row = usize::from(rect.width) * 3;
        for (line, source) in data.chunks_exact(row).enumerate() {
            let start = (usize::from(rect.y) + line) * stride + usize::from(rect.x) * 3;
            rgb[start..start + row].copy_from_slice(source);
        }
    }
}

/// True if more than a thirtieth of the pixels differ from the first: not
/// one flat colour.
fn flat_free(rgb: &[u8]) -> bool {
    let first = &rgb[..3];
    rgb.chunks_exact(3).filter(|pixel| *pixel != first).count() > rgb.len() / 3 / 30
}

/// Spec: a VSTGUI editor (Core Graphics) opens hidden and is pictured: the
/// client gets a picture that is not one flat colour, and a drag on it is
/// a parameter edit of the plug-in.
#[test]
#[ignore = "opens a test plug-in's editor, hidden; needs the hidden-editor helpers and again.vst3"]
fn a_hidden_vstgui_editor_is_pictured_and_takes_a_drag() {
    let home = var("HOME");
    let bundle = home.join("Library/Audio/Plug-Ins/VST3/again.vst3");
    let mut open = Open::new(&bundle, "AGain");
    let editor = open.drawn().expect("the picture of the editor is drawn");
    let value = open.drag_until_an_edit(editor);
    assert!(value.is_some(), "a drag on the picture is a parameter edit");
}

/// Spec: the stream cannot picture an OpenGL editor (one flat colour), so
/// while a client watches, it goes to the engine's screen: its state is
/// `OnScreen`.
#[test]
#[ignore = "shows ZamComp's window on the screen; run only on a machine that nobody uses"]
fn an_opengl_editor_goes_to_the_engines_screen() {
    let bundle = var("LAMBDA_TEST_VST3").join("ZamComp.vst3");
    let open = Open::new(&bundle, "ZamComp");
    let fx = open.fx;
    // The relay decides while a picture request waits.
    let stream = open.stream().unwrap().clone();
    stream.request(
        CLIENT,
        RequestId(1000),
        PluginRequest::Picture { fx, full: true },
    );
    let mut handle = open.handle.clone();
    wait("the editor on the engine's screen", || {
        (handle.live(fx, u64::MAX)).filter(|(live, _)| live.editor == EditorState::OnScreen)
    });
}
