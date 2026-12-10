//! The live state and the editor of a native plug-in on Linux, with
//! Superposition's real worker (architecture section 8.9, "Live state",
//! "Editors" and "Streamed editors").
//!
//! - The first test drives the supervisor's `RackHost` directly, with no
//!   engine and no audio, so the worker idles and is never replaced: the
//!   live parameter list and display texts, and the plug-in's window on the
//!   supervisor's private Xvfb display.
//! - The second runs a whole host on a private JACK server, with the window
//!   streamer: a client gets the editor's picture, drags a knob in it, and
//!   the change comes back as a window edit in the show and as the touched
//!   parameter.
//!
//! They need the `plugins` dev shell, which sets `LAMBDA_PLUGIN_HELPERS`
//! (with `sp-window-streamer`) and `LAMBDA_TEST_VST3` (native
//! `ZamComp.vst3`, which has an editor, and `LambdaTestFx.vst3`), and puts
//! `Xvfb` on `PATH`. The supervisor scans only that folder, and gets only
//! the native helpers, so it prepares no Wine prefix.
#![cfg(target_os = "linux")]

#[allow(dead_code, reason = "not every shared helper is used here")]
mod support;

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::plan::BlockFrames;
use lambda_engine::rack::{RackHost, RackSpec};
use lambda_host::clients::ClientHandle;
use lambda_host::plugin_settings::PluginSettings;
use lambda_host::plugins::{PluginHost, Plugins, SupervisorConfig};
use lambda_host::{Calibration, Host, HostConfig, Paths};
use lambda_model::{
    Change, Channel, ChannelId, ClockSource, Edit, FxId, FxInstance, InsertSlot, ParamRef,
    PluginParamId, PluginPlatform, PluginRef, SampleRate, Show, ShowId, StripRef, Width,
};
use lambda_protocol::{
    ClientHello, ClientMessage, EditorButton, EditorInput, EditorMode, EditorState, EngineMessage,
    PROTOCOL_VERSION, Picture, PluginLive, PluginRequest, RackState, Request, RequestId, Response,
    StateMode, Subscribe, Transaction,
};
use support::{DataRoot, Jackd, in_private_jack_with, wait_long};

/// Long enough for a scan, a worker start or a window.
const EVENT: Duration = Duration::from_secs(30);

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set: run in `nix develop .#plugins`"))
        .into()
}

/// A helper directory with the native worker, the scanner and the window
/// streamer only: no Windows helpers, so no Wine prefix.
fn native_helpers(data: &Path) -> PathBuf {
    let helpers = var("LAMBDA_PLUGIN_HELPERS");
    let dir = data.join("helpers");
    std::fs::create_dir_all(&dir).unwrap();
    for name in [
        "sp-plugin-worker",
        "sp-plugin-scanner",
        "sp-window-streamer",
    ] {
        std::os::unix::fs::symlink(helpers.join(name), dir.join(name)).unwrap();
    }
    dir
}

/// The live state of `fx` once `ready` holds for it. A timeout shows the
/// supervisor's notes.
fn live_when(
    handle: &mut Plugins,
    fx: FxId,
    since: u64,
    what: &str,
    ready: impl Fn(&PluginLive) -> bool,
) -> (PluginLive, u64) {
    let deadline = Instant::now() + EVENT;
    loop {
        if let Some(live) = handle.live(fx, since).filter(|(live, _)| ready(live)) {
            return live;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {:?}; notes {:?}",
            handle.live(fx, since),
            handle.notes(0)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Spec (section 5.1, "Live state"): the show holds no value of `fx`, so
/// once every parameter was read, the read values come as news, once, as
/// the plug-in has them. They are no window edits.
fn assert_adopted(handle: &mut Plugins, fx: FxId, live: &PluginLive) {
    let adopted = handle.take_news().values;
    assert!(!adopted.is_empty(), "the adopted values");
    for (id, param, value) in &adopted {
        let read = (live.texts.iter())
            .find(|text| text.id == *param)
            .expect("an adopted value was read");
        assert_eq!(
            (*id, value.to_bits()),
            (fx, read.value.to_bits()),
            "{param:?}"
        );
    }
}

/// Spec: a running native plug-in gives its live parameter list and its
/// own display texts, the read values that the show does not hold (once),
/// and a new text after a value change. Its window opens
/// on the private display, stays open (the worker's preview poll says so),
/// comes to the front when it is open, and closes; the close saves the
/// plug-in's state because the instance has one.
#[test]
#[ignore = "requires the plug-in helpers, the test plug-ins and Xvfb (nix develop .#plugins)"]
fn a_native_plugin_gives_live_texts_and_its_window_opens_and_closes() {
    let data = DataRoot::new();
    let dir = data.0.join("plugins");
    std::fs::create_dir_all(&dir).unwrap();
    let host = PluginHost::start(SupervisorConfig {
        helpers: native_helpers(&data.0),
        folders: Some(vec![var("LAMBDA_TEST_VST3")]),
        dir,
        cores: Vec::new(),
        window_cap: None,
        vm: None,
    })
    .unwrap();
    let mut handle = host.handle();
    wait_long("the plug-in scan", EVENT, || handle.scanned().then_some(()));
    assert!(
        !handle
            .notes(0)
            .iter()
            .any(|note| note.contains("no private display")),
        "{:?}",
        handle.notes(0)
    );
    let plugin: PluginRef = (handle.catalog().into_iter())
        .find(|plugin| plugin.name == "ZamComp" && plugin.platform == PluginPlatform::Native)
        .expect("ZamComp is in the catalogue");
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin.clone());
    let spec = RackSpec {
        strip: StripRef::Channel(ChannelId::generate()),
        width: Width::Mono,
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(128).unwrap(),
        window: Duration::from_millis(1),
        runtime: lambda_engine::rack::RackRuntime::LINUX,
        plugins: vec![fx.clone()],
    };
    let lane = handle.open(&spec);

    // The live parameter list and the plug-in's own texts.
    let (live, mark) = live_when(&mut handle, fx.id, 0, "the live parameters", |live| {
        live.params
    });
    let params = handle.params(fx.id, &plugin).expect("a parameter list");
    for text in &live.texts {
        let name = (params.iter())
            .find(|param| param.id == text.id)
            .map_or("?", |param| param.name.as_str());
        eprintln!("text: {name} = {:?} ({})", text.text, text.value);
    }
    assert!(!live.texts.is_empty(), "display texts");
    assert!(live.texts.iter().any(|text| !text.text.is_empty()));
    assert_adopted(&mut handle, fx.id, &live);
    let param = (params.iter())
        .find(|param| !param.read_only && !param.hidden && !param.bypass && param.steps == 0)
        .expect("a continuous parameter");
    let before = (live.texts.iter())
        .find(|text| text.id == param.id)
        .expect("its text")
        .clone();
    let value = if before.value > 0.5 { 0.0 } else { 1.0 };
    handle.set_value(fx.id, param.id, value);
    let (live, _) = live_when(&mut handle, fx.id, mark, "a new text", |live| {
        live.texts.iter().any(|text| text.id == param.id)
    });
    let after = live.texts.iter().find(|text| text.id == param.id).unwrap();
    eprintln!("{}: {:?} -> {:?}", param.name, before.text, after.text);
    assert_eq!(after.value.to_bits(), value.to_bits());
    assert_ne!(after.text, before.text, "the text follows the value");

    // The window, on the private display.
    assert_ne!(live.editor, EditorState::None, "ZamComp has an editor");
    assert!(
        handle.save_state(fx.id).is_some(),
        "the instance has a state"
    );
    assert!(handle.editor(fx.id, true));
    live_when(&mut handle, fx.id, u64::MAX, "the open window", |live| {
        live.editor == EditorState::Open
    });
    // Several preview polls: the worker says that the window is open.
    thread::sleep(Duration::from_secs(1));
    assert_eq!(
        handle.live(fx.id, u64::MAX).unwrap().0.editor,
        EditorState::Open
    );
    assert!(handle.editor(fx.id, true), "to the front");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        handle.live(fx.id, u64::MAX).unwrap().0.editor,
        EditorState::Open
    );
    assert!(handle.editor(fx.id, false));
    live_when(&mut handle, fx.id, u64::MAX, "the closed window", |live| {
        live.editor == EditorState::Closed
    });
    let news = handle.take_news();
    assert!(
        news.states
            .iter()
            .any(|(id, state)| *id == fx.id && !state.is_empty()),
        "the close saved the state"
    );
    assert!(news.values.is_empty(), "no edit in the window: {news:?}");
    drop(lane);
}

/// An in-process client that keeps every message it has not looked at.
struct Client {
    handle: ClientHandle,
    waiting: Vec<EngineMessage>,
    next: u32,
}

impl Client {
    fn new(handle: ClientHandle) -> Self {
        handle
            .send(ClientMessage::Hello(ClientHello {
                version: PROTOCOL_VERSION,
                token: None,
            }))
            .unwrap();
        Self {
            handle,
            waiting: Vec::new(),
            next: 1,
        }
    }

    fn send(&mut self, request: Request) -> RequestId {
        let id = RequestId(self.next);
        self.next += 1;
        self.handle
            .send(ClientMessage::Request(id, request))
            .unwrap();
        id
    }

    /// The first message that `pick` takes within `timeout`, or `None`.
    fn take<T>(
        &mut self,
        timeout: Duration,
        mut pick: impl FnMut(&EngineMessage) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(index) = self.waiting.iter().position(|m| pick(m).is_some()) {
                return pick(&self.waiting.remove(index));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self
                .handle
                .recv_timeout(left.min(Duration::from_millis(50)))
            {
                Ok(Some(message)) => self.waiting.push(message),
                Ok(None) if left.is_zero() => return None,
                Ok(None) => {}
                Err(error) => panic!("the client was detached: {error}"),
            }
            // Meter frames pile up; keep only the newest few.
            if self.waiting.len() > 256 {
                self.waiting.drain(..128);
            }
        }
    }

    fn answer(&mut self, id: RequestId, timeout: Duration) -> Option<Response> {
        self.take(timeout, |message| match message {
            EngineMessage::Response(to, response) if *to == id => Some((**response).clone()),
            _ => None,
        })
    }

    fn request(&mut self, request: Request) -> Response {
        let id = self.send(request);
        self.answer(id, EVENT)
            .unwrap_or_else(|| panic!("no answer to request {id:?}"))
    }

    fn picture(&mut self, fx: FxId, full: bool, timeout: Duration) -> Option<Picture> {
        let id = self.send(Request::Plugin(PluginRequest::Picture { fx, full }));
        match self.answer(id, timeout)? {
            Response::Picture(picture) => Some(*picture),
            other => panic!("not a picture: {other:?}"),
        }
    }

    /// The plug-in's live state in the next meter frame where `ready`
    /// holds.
    fn live(&mut self, fx: FxId, what: &str, ready: impl Fn(&PluginLive) -> bool) -> PluginLive {
        self.take(EVENT, |message| match message {
            EngineMessage::Meters(frame) => (frame.fx.iter())
                .filter(|meters| meters.fx == fx)
                .find_map(|meters| meters.plugin.clone().filter(&ready)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("timed out waiting for {what}"))
    }

    /// The parameter of `fx` in the next delta that sets one, within
    /// `timeout`.
    fn window_edit(&mut self, fx: FxId, timeout: Duration) -> Option<(PluginParamId, f32)> {
        self.take(timeout, |message| match message {
            EngineMessage::Delta(delta) => match &delta.change {
                Change::Sets(sets) => sets.iter().find_map(|set| match (set.target, set.value) {
                    (ParamRef::Plugin(id, param), lambda_model::ParamValue::Number(value))
                        if id == fx =>
                    {
                        Some((param, value))
                    }
                    _ => None,
                }),
                _ => None,
            },
            _ => None,
        })
    }

    fn input(&mut self, fx: FxId, input: EditorInput) {
        let id = self.send(Request::Plugin(PluginRequest::Input(fx, input)));
        assert_eq!(self.answer(id, EVENT), Some(Response::Done));
    }
}

/// The pixel count of a picture's rectangles, and its compressed bytes.
fn coverage(picture: &Picture) -> (usize, usize) {
    (picture.rects.iter()).fold((0, 0), |(area, bytes), rect| {
        (
            area + usize::from(rect.width) * usize::from(rect.height),
            bytes + rect.pixels.len(),
        )
    })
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

/// True if more than a thirtieth of the pixels differ from the first.
fn drawn(rgb: &[u8]) -> bool {
    let first = &rgb[..3];
    rgb.chunks_exact(3).filter(|pixel| *pixel != first).count() > rgb.len() / 3 / 30
}

/// A host on the private JACK server `server`, with a channel that runs
/// `ZamComp`, and a client that subscribes to its live state. Returns the
/// host, the data directory and server, the client and the instance.
fn editor_host(server: &str) -> (Host, (DataRoot, Jackd), Client, FxId) {
    let (jack, device) = Jackd::start_with(server, SampleRate::Hz48000, 128);
    let data = DataRoot::new();
    let paths = Paths::open(&lambda_host::DataDir::At(data.0.clone())).unwrap();
    let cores = thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get);
    PluginSettings {
        cores: vec![cores - 1],
        ..PluginSettings::default()
    }
    .save(&paths)
    .unwrap();
    let show = Show::new(
        ShowId::generate(),
        "Editor",
        SampleRate::Hz48000,
        ClockSource::Local(device),
    );
    lambda_engine::store::ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&lambda_model::cbor::encode(&show))
        .unwrap();
    let host = Host::start(HostConfig {
        plugins: Some(native_helpers(&data.0)),
        vst3_folders: Some(vec![var("LAMBDA_TEST_VST3")]),
        ..data.config(Calibration::Never)
    })
    .unwrap();
    let plugins = host.plugins().expect("the host runs plug-ins").clone();
    let mut client = Client::new(host.attach());
    let capabilities = client
        .take(EVENT, |message| match message {
            EngineMessage::Capabilities(capabilities) => Some(capabilities.clone()),
            _ => None,
        })
        .expect("capabilities");
    assert_eq!(
        capabilities.plugin_editors,
        Some(EditorMode::Stream),
        "notes {:?}",
        plugins.notes(0)
    );
    wait_long("the plug-in scan", EVENT, || {
        plugins.scanned().then_some(())
    });
    let Response::Plugins(catalog) = client.request(Request::Plugin(PluginRequest::Catalog)) else {
        panic!("no catalogue");
    };
    let zam = (catalog.iter())
        .find(|plugin| plugin.name == "ZamComp" && plugin.platform == PluginPlatform::Native)
        .expect("ZamComp")
        .clone();
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, zam);
    let id = fx.id;
    let channel = Channel::new(ChannelId::generate(), "Comp", Width::Mono);
    let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        fx: vec![id],
        ..Subscribe::default()
    })) else {
        panic!("no subscription");
    };
    let edits = vec![
        Edit::AddChannel {
            channel: channel.clone(),
            at: 0,
        },
        Edit::CreateFx {
            fx,
            slot: InsertSlot {
                strip: StripRef::Channel(channel.id),
                index: 0,
            },
        },
    ];
    let accepted = client.request(Request::Transaction(Transaction {
        base: subscribed.revision,
        edits,
    }));
    assert!(matches!(accepted, Response::Accepted(_)), "{accepted:?}");
    wait_long("the rack", EVENT, || {
        (host.status().racks.iter())
            .any(|rack| rack.state == RackState::Running)
            .then_some(())
    });
    client.live(id, "the live parameters", |live| live.params);
    (host, (data, jack), client, id)
}

/// Drags up from points of a grid over the editor window until a knob
/// turns: where the drag started, and the window edit that the show
/// commits. The rows near the middle come first: `ZamComp`'s knobs are
/// there.
fn turn_a_knob(
    client: &mut Client,
    id: FxId,
    editor: lambda_protocol::PictureWindow,
) -> Option<((i16, i16), (PluginParamId, f32))> {
    let (width, height) = (
        i16::try_from(editor.width).unwrap(),
        i16::try_from(editor.height).unwrap(),
    );
    for row in [3, 4, 5, 2] {
        for column in 1..20 {
            let (x, y) = (width * column / 20, height * row / 6);
            client.input(id, EditorInput::Move { x, y });
            let button = |pressed| EditorInput::Button {
                x,
                y,
                button: EditorButton::Left,
                pressed,
            };
            client.input(id, button(true));
            // The plug-in reads each move in its own pass.
            for step in 1..=6 {
                thread::sleep(Duration::from_millis(30));
                client.input(
                    id,
                    EditorInput::Move {
                        x,
                        y: y - step * 10,
                    },
                );
            }
            client.input(
                id,
                EditorInput::Button {
                    x,
                    y: y - 60,
                    button: EditorButton::Left,
                    pressed: false,
                },
            );
            if let Some(found) = client.window_edit(id, Duration::from_secs(1)) {
                eprintln!("a drag at ({x}, {y}) set {found:?}");
                return Some(((x, y), found));
            }
        }
    }
    None
}

/// Spec: on Linux the host streams a plug-in's editor to its clients. The
/// engine declares streamed editors; the client that opens the editor gets
/// its picture (the whole window first: not blank, the window's size), and
/// its input reaches the plug-in: a drag on a knob is a window edit that
/// the show commits, and the touched parameter. Then a picture has only
/// the changed rectangles. After the close, no picture comes.
#[test]
#[ignore = "requires jackd, the plug-in helpers with the window streamer, the test plug-ins and Xvfb (nix develop .#plugins)"]
fn a_streamed_editor_shows_its_picture_and_takes_a_drag() {
    let vars = [(
        "LAMBDA_PLUGIN_HELPERS",
        var("LAMBDA_PLUGIN_HELPERS").into_os_string(),
    )];
    in_private_jack_with(
        "a_streamed_editor_shows_its_picture_and_takes_a_drag",
        "editor",
        &vars,
        |server| {
            let (host, _keep, mut client, id) = editor_host(server);
            let plugins = host.plugins().expect("the host runs plug-ins").clone();

            // The whole window first, after the open.
            assert_eq!(
                client.request(Request::Plugin(PluginRequest::OpenEditor(id))),
                Response::Done
            );
            let full = client
                .picture(id, true, EVENT)
                .unwrap_or_else(|| panic!("no picture; notes {:?}", plugins.notes(0)));
            let editor = full.windows[0];
            let (area, bytes) = coverage(&full);
            eprintln!(
                "full picture: {} x {} pixels, {} rectangles, {bytes} bytes of pixels",
                editor.width,
                editor.height,
                full.rects.len()
            );
            assert!(editor.width > 100 && editor.height > 50, "{editor:?}");
            assert_eq!(area, usize::from(editor.width) * usize::from(editor.height));
            assert!(full.control, "the client that opened it holds it");
            // The plug-in draws after its window maps: the changes follow.
            let mut rgb = vec![0; usize::from(editor.width) * usize::from(editor.height) * 3];
            paint(&mut rgb, &full);
            let deadline = Instant::now() + EVENT;
            while !drawn(&rgb) {
                assert!(Instant::now() < deadline, "the picture stays blank");
                if let Some(change) = client.picture(id, false, Duration::from_secs(1)) {
                    assert_eq!(change.windows[0], editor);
                    paint(&mut rgb, &change);
                }
            }
            let again = client
                .picture(id, true, EVENT)
                .expect("a full picture again");
            let (area, bytes) = coverage(&again);
            assert_eq!(area, usize::from(editor.width) * usize::from(editor.height));
            eprintln!("full picture, drawn: {bytes} bytes of pixels");

            let (_, (param, _)) =
                turn_a_knob(&mut client, id, editor).expect("a drag on the window turns a knob");
            client.live(id, "the touched parameter", |live| {
                live.touched == Some(param)
            });
            let change = (0..20)
                .find_map(|_| client.picture(id, false, Duration::from_secs(1)))
                .expect("a picture of the change");
            let (area, bytes) = coverage(&change);
            eprintln!(
                "change picture: {} rectangles, {area} pixels, {bytes} bytes of pixels",
                change.rects.len()
            );
            assert!(area > 0 && area < usize::from(editor.width) * usize::from(editor.height));

            // Closed: the window goes, and no picture comes.
            assert_eq!(
                client.request(Request::Plugin(PluginRequest::CloseEditor(id))),
                Response::Done
            );
            client.live(id, "the closed window", |live| {
                live.editor == EditorState::Closed
            });
            let later = client.picture(id, false, Duration::from_secs(2));
            assert!(later.is_none(), "a picture after the close: {later:?}");
            drop(host);
        },
    );
}

/// A client's view of the editor while it keeps one picture request in
/// flight, as a UI does: the window's RGB pixels and the request.
struct Viewing {
    fx: FxId,
    asked: RequestId,
    rgb: Vec<u8>,
}

impl Viewing {
    fn new(client: &mut Client, fx: FxId, editor: lambda_protocol::PictureWindow) -> Self {
        let asked = client.send(Request::Plugin(PluginRequest::Picture { fx, full: true }));
        Self {
            fx,
            asked,
            rgb: vec![0; usize::from(editor.width) * usize::from(editor.height) * 3],
        }
    }

    /// Waits until `deadline` for the answer to the request in flight. A
    /// picture is painted, and the next request goes at once. Returns when
    /// it came.
    fn next(&mut self, client: &mut Client, deadline: Instant) -> Option<Instant> {
        let left = deadline.saturating_duration_since(Instant::now());
        let response = client.answer(self.asked, left)?;
        let came = Instant::now();
        let Response::Picture(picture) = response else {
            panic!("not a picture: {response:?}");
        };
        paint(&mut self.rgb, &picture);
        self.asked = client.send(Request::Plugin(PluginRequest::Picture {
            fx: self.fx,
            full: false,
        }));
        Some(came)
    }

    /// Paints every picture until none came for `quiet`.
    fn settle(&mut self, client: &mut Client, quiet: Duration) {
        while self.next(client, Instant::now() + quiet).is_some() {}
    }
}

/// The median, 95th percentile and largest of `samples`, in milliseconds.
fn spread(samples: &mut [Duration]) -> (f64, f64, f64) {
    samples.sort();
    let at = |percent: usize| samples[(samples.len() - 1) * percent / 100].as_secs_f64() * 1000.0;
    (at(50), at(95), at(100))
}

/// Measures the latency of a streamed editor: from a drag step that the
/// client sends on a knob of `ZamComp` to the first picture at the client
/// that holds the knob's new look. The client keeps one picture request in
/// flight and asks again at once, as a UI does. The new look is the one that
/// the window settles at. Two cases: a step after the stream was quiet, and
/// a step soon (0 to 25 ms) after the first picture of a step before, as in
/// a drag.
#[test]
#[allow(clippy::too_many_lines, reason = "one measurement, step by step")]
#[ignore = "a measurement: requires jackd, the plug-in helpers with the window streamer, the test plug-ins and Xvfb (nix develop .#plugins)"]
fn a_streamed_editor_shows_a_drag_soon() {
    const SAMPLES: usize = 60;
    let vars = [(
        "LAMBDA_PLUGIN_HELPERS",
        var("LAMBDA_PLUGIN_HELPERS").into_os_string(),
    )];
    in_private_jack_with(
        "a_streamed_editor_shows_a_drag_soon",
        "editor-latency",
        &vars,
        |server| {
            let (host, _keep, mut client, id) = editor_host(server);
            assert_eq!(
                client.request(Request::Plugin(PluginRequest::OpenEditor(id))),
                Response::Done
            );
            let editor = client.picture(id, true, EVENT).expect("a picture").windows[0];
            let ((x, y), _) =
                turn_a_knob(&mut client, id, editor).expect("a drag on the window turns a knob");
            let mut view = Viewing::new(&mut client, id, editor);
            view.settle(&mut client, Duration::from_millis(500));
            assert!(drawn(&view.rgb), "the picture stays blank");

            // Hold the knob, again whenever a step changes nothing.
            let act = |client: &mut Client, input| {
                client.send(Request::Plugin(PluginRequest::Input(id, input)));
            };
            let hold = |client: &mut Client| {
                for pressed in [false, true] {
                    act(client, EditorInput::Move { x, y });
                    let button = EditorButton::Left;
                    act(
                        client,
                        EditorInput::Button {
                            x,
                            y,
                            button,
                            pressed,
                        },
                    );
                }
            };
            hold(&mut client);
            let mut unchanged = 0;
            let heights = [y - 12, y + 12];

            // A cheap generator of the waits, so runs differ in phase.
            let mut seed = u64::from(std::process::id()) | 1;
            let mut random = |below: u64| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed % below
            };
            let quiet = Duration::from_millis(120);
            let mut after_quiet = Vec::new();
            let mut dragged = Vec::new();
            let mut sample = 0;
            while dragged.len() < SAMPLES {
                sample += 1;
                let in_drag = after_quiet.len() >= SAMPLES;
                let target = sample % 2;
                view.settle(&mut client, quiet + Duration::from_millis(random(50)));
                if in_drag {
                    // A step to the middle first; the measured step goes
                    // soon after its first picture.
                    act(&mut client, EditorInput::Move { x, y });
                    let came = view
                        .next(&mut client, Instant::now() + EVENT)
                        .expect("a picture of the first step");
                    let at = came + Duration::from_micros(random(25_000));
                    thread::sleep(at.saturating_duration_since(Instant::now()));
                }
                let before = view.rgb.clone();
                let sent = Instant::now();
                act(
                    &mut client,
                    EditorInput::Move {
                        x,
                        y: heights[target],
                    },
                );
                // Every picture until the window is quiet: the step shows
                // in the first one that has the last look.
                let mut pictures = Vec::new();
                while let Some(came) = view.next(&mut client, Instant::now() + quiet) {
                    pictures.push((came, view.rgb.clone()));
                }
                if view.rgb == before {
                    unchanged += 1;
                    assert!(unchanged < 10, "the steps change nothing");
                    hold(&mut client);
                    continue;
                }
                unchanged = 0;
                let (came, _) = (pictures.iter())
                    .find(|(_, rgb)| *rgb == view.rgb)
                    .expect("the last picture has the last look");
                (if in_drag {
                    &mut dragged
                } else {
                    &mut after_quiet
                })
                .push(*came - sent);
            }
            for (name, samples) in [
                ("after quiet", &mut after_quiet),
                ("in a drag", &mut dragged),
            ] {
                let (median, p95, max) = spread(samples);
                eprintln!(
                    "latency {name}: {} samples, median {median:.1} ms, 95th percentile \
                     {p95:.1} ms, largest {max:.1} ms",
                    samples.len()
                );
            }
            drop(host);
        },
    );
}
