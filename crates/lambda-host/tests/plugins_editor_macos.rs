//! The streamed editor on macOS, with Superposition's real supervisor and
//! worker and a rack that plays: the worker opens the editor in a window
//! that stays off the desktop, the window server pictures it (also a view
//! that draws with OpenGL or Metal), the pictures reach a client, and the
//! client's input reaches the plug-in. All the while the rack plays its
//! blocks: an open, pictured editor costs it no block (architecture section
//! 8.9, "Streamed editors").
//!
//! The offline engine renders one block per block period in real time, as
//! in `plugins_paced`; no audio device is used. Each test opens one plug-in
//! and never shows or focuses a window; it closes the editor and stops the
//! worker at the end, also when it fails. They need the helpers built with
//! the hidden editor and the window-server capture (`LAMBDA_PLUGIN_HELPERS`)
//! and their plug-in:
//!
//! - `a_hidden_vstgui_editor_plays_on`, `a_hidden_editor_follows_input_soon`
//!   and `an_editor_opens_soon`: the VST3 SDK's `again.vst3` in
//!   `~/Library/Audio/Plug-Ins/VST3` (VSTGUI, Core Graphics);
//! - `a_hidden_opengl_editor_plays_on`: `ZamComp.vst3` of `LAMBDA_TEST_VST3`
//!   (`nix develop .#plugins`; DPF, OpenGL);
//! - `a_hidden_juce_editor_plays_on`: `FETish.vst3` in
//!   `/Library/Audio/Plug-Ins/VST3` (JUCE; free, with no licence window).
//!
//! The supervisor scans only a folder with a link to that one plug-in.
#![cfg(target_os = "macos")]

#[allow(dead_code, reason = "this test starts no private jackd")]
mod support;

use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::FxKinds;
use lambda_engine::control::ClientId;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::rack::{Qualification, RackConfig, RackHost, RackRules};
use lambda_host::plugins::check::rack_show;
use lambda_host::plugins::{PluginHost, Plugins, SupervisorConfig};
use lambda_model::{FxId, PluginPlatform, SampleRate};
use lambda_protocol::{
    EditorButton, EditorInput, EditorState, Picture, PictureWindow, PluginRequest, RackReport,
    RackState, RequestId, Response,
};
use support::DataRoot;

/// The owner's pace in the first Mac report: 64 frames at 96 kHz, two thirds of
/// a millisecond a block.
const BLOCK: u16 = 64;
const RATE: u32 = 96_000;
const FRAMES: usize = BLOCK as usize;
/// Long enough for a scan, a worker start or a window.
const EVENT: Duration = Duration::from_secs(30);
/// The client that watches and holds the editor.
const CLIENT: ClientId = ClientId(1);
/// Blocks that the rack plays while the editor is open and pictured.
const PLAYED: u32 = 1500;

/// The engine with one rack of the plug-in, its supervisor and the pace of
/// its blocks. Dropping it closes the editor, then the engine closes its
/// lane, then the supervisor stops the worker, then the data goes.
struct Rig {
    offline: Option<Offline>,
    host: Option<PluginHost>,
    handle: Plugins,
    fx: FxId,
    next: Instant,
    asked: u32,
    _policy: sp_shared_memory_os::AudioThreadPolicy,
    _data: DataRoot,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.handle.editor(self.fx, false);
        drop(self.offline.take());
        drop(self.host.take());
    }
}

impl Rig {
    /// Scans a folder with a link to `bundle` only and starts an engine
    /// whose first channel runs the class whose name starts with `name`.
    /// Returns when the rack plays.
    fn start(bundle: &Path, name: &str) -> Self {
        let data = DataRoot::new();
        let folder = data.0.join("vst3");
        let dir = data.0.join("plugins");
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
        let deadline = Instant::now() + EVENT;
        while !handle.scanned() {
            assert!(Instant::now() < deadline, "the scan did not end");
            thread::sleep(Duration::from_millis(20));
        }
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
        let (show, fx) = rack_show(plugin, SampleRate::Hz96000);
        let rules = RackRules {
            qualified: vec![Qualification {
                platform: PluginPlatform::Native,
                block: BlockFrames::new(BLOCK).unwrap(),
                floor: Duration::ZERO,
            }],
            mixed: Vec::new(),
            vm: Vec::new(),
            max_workers: 16,
            worker_cores: true,
            costs: Vec::new(),
            versions: None,
        };
        let offline = Offline::with_racks(
            show,
            OfflineConfig {
                block: BlockFrames::new(BLOCK).unwrap(),
                io: IoChannels {
                    inputs: 2,
                    outputs: 2,
                },
                workers: NonZeroU16::MIN,
                fx: FxKinds::default(),
            },
            Some(RackConfig {
                host: Box::new(host.handle()),
                rules,
                editors: None,
            }),
        )
        .expect("the rack show is admitted");
        let mut policy = sp_shared_memory_os::AudioThreadPolicy::new().unwrap();
        policy.enter(u32::from(BLOCK), RATE).unwrap();
        let mut rig = Self {
            offline: Some(offline),
            host: Some(host),
            handle,
            fx,
            next: Instant::now(),
            asked: 0,
            _policy: policy,
            _data: data,
        };
        rig.until("the rack plays", |rig| {
            rig.report().state == RackState::Running
        });
        rig
    }

    /// Renders one block when it is due.
    fn block(&mut self) {
        let period = Duration::from_secs_f64(f64::from(BLOCK) / f64::from(RATE));
        let now = Instant::now();
        if now < self.next {
            thread::sleep(self.next - now);
        } else if now > self.next + period {
            self.next = now;
        }
        self.next += period;
        let inputs = [[0.25_f32; FRAMES], [0.0; FRAMES]];
        let mut outputs = [vec![0.0; FRAMES], vec![0.0; FRAMES]];
        let [a, b] = &mut outputs;
        (self.offline.as_mut().unwrap()).render_block(
            &[&inputs[0], &inputs[1]],
            &mut [a.as_mut_slice(), b.as_mut_slice()],
        );
    }

    /// Renders blocks until `done` holds.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + EVENT;
        while !done(self) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {:?}; notes {:?}",
                self.report(),
                self.handle.notes(0)
            );
            self.block();
        }
    }

    fn report(&self) -> RackReport {
        self.offline.as_ref().unwrap().control().racks().remove(0)
    }

    /// Sends a request of [`CLIENT`] to the window stream; its answer comes
    /// from [`Self::answer`].
    fn ask(&mut self, request: PluginRequest) -> RequestId {
        self.asked += 1;
        let id = RequestId(self.asked);
        let stream = self.handle.stream().expect("macOS streams editors").clone();
        stream.request(CLIENT, id, request);
        id
    }

    /// The answer to request `id`, rendering blocks while it is on its way.
    fn answer(&mut self, id: RequestId) -> Response {
        let stream = self.handle.stream().unwrap().clone();
        let mut answer = None;
        self.until("an answer", |_| {
            answer = (stream.take().into_iter())
                .find(|(client, asked, _)| *client == CLIENT && *asked == id)
                .map(|(_, _, response)| response);
            answer.is_some()
        });
        answer.unwrap()
    }

    fn picture(&mut self, full: bool) -> Picture {
        let fx = self.fx;
        let id = self.ask(PluginRequest::Picture { fx, full });
        match self.answer(id) {
            Response::Picture(picture) => *picture,
            other => panic!("not a picture: {other:?}"),
        }
    }

    fn input(&mut self, input: EditorInput) {
        let fx = self.fx;
        let id = self.ask(PluginRequest::Input(fx, input));
        assert_eq!(self.answer(id), Response::Done);
    }

    /// Opens the editor (hidden) and holds it; returns its window once its
    /// picture is drawn ([`drawn`]).
    fn open_drawn(&mut self) -> PictureWindow {
        let fx = self.fx;
        assert!(self.handle.editor(fx, true));
        let mut handle = self.handle.clone();
        self.until("the open editor", |_| {
            (handle.live(fx, u64::MAX)).is_some_and(|(live, _)| live.editor == EditorState::Open)
        });
        self.handle.stream().unwrap().hold(CLIENT, fx);
        let full = self.picture(true);
        let editor = full.windows[0];
        eprintln!("editor window: {} x {}", editor.width, editor.height);
        let mut rgb = vec![0; usize::from(editor.width) * usize::from(editor.height) * 3];
        paint(&mut rgb, &full);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !drawn(&rgb) {
            assert!(
                Instant::now() < deadline,
                "the editor's picture is not drawn"
            );
            let change = self.picture(false);
            paint(&mut rgb, &change);
        }
        editor
    }

    /// Drags up from points of a grid over the editor until the plug-in
    /// reports a touched parameter; returns the point of that drag.
    fn drag_until_touched(&mut self, editor: PictureWindow) -> (i16, i16) {
        let fx = self.fx;
        let (width, height) = (
            i16::try_from(editor.width).unwrap(),
            i16::try_from(editor.height).unwrap(),
        );
        let mut handle = self.handle.clone();
        for row in [3, 4, 2, 5, 1] {
            for column in 1..12 {
                let (x, y) = (width * column / 12, height * row / 6);
                // Up and to the right, then back: a knob or a slider moves one way or the
                // other, also one that starts at an end of its range.
                for direction in [1_i16, -1] {
                    let button = |x, y, pressed| EditorInput::Button {
                        x,
                        y,
                        button: EditorButton::Left,
                        pressed,
                    };
                    self.input(EditorInput::Move { x, y });
                    self.input(button(x, y, true));
                    for step in 1..=6 {
                        for _ in 0..16 {
                            self.block();
                        }
                        self.input(EditorInput::Move {
                            x: x + direction * step * 10,
                            y: y - direction * step * 10,
                        });
                    }
                    self.input(button(x + direction * 60, y - direction * 60, false));
                    for _ in 0..120 {
                        self.block();
                    }
                    if (handle.live(fx, u64::MAX)).is_some_and(|(live, _)| live.touched.is_some()) {
                        eprintln!("a drag at ({x}, {y}) touched a parameter");
                        return (x, y);
                    }
                }
            }
        }
        panic!(
            "no drag on the picture touched a parameter: {:?}",
            handle.live(fx, 0).map(|(live, _)| live)
        );
    }

    /// Plays [`PLAYED`] blocks while a client keeps asking for pictures,
    /// and returns the rack report from before and after.
    fn play_while_pictured(&mut self) -> (RackReport, RackReport) {
        let before = self.report();
        let fx = self.fx;
        let mut waiting = self.ask(PluginRequest::Picture { fx, full: false });
        let stream = self.handle.stream().unwrap().clone();
        let mut pictures = 0;
        for _ in 0..PLAYED {
            self.block();
            if stream.take().into_iter().any(|(_, id, _)| id == waiting) {
                pictures += 1;
                waiting = self.ask(PluginRequest::Picture { fx, full: false });
            }
        }
        eprintln!("{PLAYED} blocks with the editor pictured: {pictures} pictures");
        (before, self.report())
    }
}

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set"))
        .into()
}

/// Paints the editor window's rectangles of `picture` into `rgb`.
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

/// True if the picture has at least 100 colours: a plug-in's editor draws
/// images, text and gradients, while a window it left empty shows its
/// background and a few shades at its edges (31 for `ZamComp`'s, which pugl
/// did not draw).
fn drawn(rgb: &[u8]) -> bool {
    let colours: std::collections::HashSet<&[u8]> = rgb.chunks_exact(3).collect();
    colours.len() >= 100
}

/// The hidden editor of the plug-in `bundle` is pictured and takes a drag,
/// and the rack plays [`PLAYED`] more blocks with it open and pictured with
/// no new miss, fallback or replacement.
fn hidden_editor_plays_on(bundle: &Path, name: &str) {
    let mut rig = Rig::start(bundle, name);
    let start = rig.report();
    let editor = rig.open_drawn();
    rig.drag_until_touched(editor);
    let (before, after) = rig.play_while_pictured();
    eprintln!("from the start: {start:?}\nafter: {after:?}");
    assert_eq!(after.state, RackState::Running, "{after:?}");
    assert_eq!(
        (after.misses, after.fallbacks, after.replacements),
        (start.misses, start.fallbacks, start.replacements),
        "the open editor cost the rack blocks; before the last {PLAYED}: {before:?}"
    );
}

/// Spec: the picture of a hidden editor follows the client's input soon and
/// often (architecture section 8.9, "Streamed editors"), and the rack plays on
/// with no new miss. A drag on `AGain`'s slider, one step every 20 ms for 3 s,
/// gives at least 25 changed pictures a second at the client (about 32 on an
/// M4 Pro; 26 before the worker took each picture as it came). Then each
/// single step shows in a picture at the client within 50 ms (median; about
/// 20 ms, and 57 ms before). It prints the rate, the delays and the worker's
/// CPU time while it changes, while it is still and while nobody watches it.
/// `FETish` does not serve
/// here: its knobs redraw only about 8 times a second during a drag.
#[test]
#[ignore = "opens again.vst3's editor, hidden; needs the hidden-editor helpers"]
#[allow(clippy::too_many_lines, reason = "one scenario, step by step")]
fn a_hidden_editor_follows_input_soon() {
    let bundle = var("HOME").join("Library/Audio/Plug-Ins/VST3/again.vst3");
    let mut rig = Rig::start(&bundle, "AGain");
    let start = rig.report();
    let editor = rig.open_drawn();
    let (x, y) = rig.drag_until_touched(editor);
    let fx = rig.fx;
    let stream = rig.handle.stream().unwrap().clone();
    let button = |x, y, pressed| EditorInput::Button {
        x,
        y,
        button: EditorButton::Left,
        pressed,
    };
    let worker_cpu = || {
        let out = std::process::Command::new("pgrep")
            .args(["-P", &std::process::id().to_string(), "sp-plugin-worker"])
            .output()
            .unwrap();
        let pid = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let out = std::process::Command::new("ps")
            .args(["-o", "cputime=", "-p", &pid])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let (minutes, seconds) = text.split_once(':').unwrap();
        minutes.parse::<f64>().unwrap() * 60.0 + seconds.parse::<f64>().unwrap()
    };

    // A drag for 3 s: one step each 20 ms, up and down.
    rig.input(EditorInput::Move { x, y });
    rig.input(button(x, y, true));
    let mut waiting = rig.ask(PluginRequest::Picture { fx, full: false });
    let (started, cpu) = (Instant::now(), worker_cpu());
    let (mut pictures, mut step, mut next_step) = (0, 0_i16, Instant::now());
    while started.elapsed() < Duration::from_secs(3) {
        if Instant::now() >= next_step {
            next_step += Duration::from_millis(20);
            step += 1;
            // Down and up around the press, so a knob at an end of its range moves too.
            let offset = (step % 20 - 10).abs() * 4 - 20;
            let to = EditorInput::Move {
                x: x - offset,
                y: y + offset,
            };
            let _ = rig.ask(PluginRequest::Input(fx, to));
        }
        rig.block();
        for (_, id, response) in stream.take() {
            if id == waiting {
                if let Response::Picture(picture) = response
                    && !picture.rects.is_empty()
                {
                    pictures += 1;
                }
                waiting = rig.ask(PluginRequest::Picture { fx, full: false });
            }
        }
    }
    let (wall, cpu) = (started.elapsed(), worker_cpu() - cpu);
    let rate = f64::from(pictures) / wall.as_secs_f64();
    eprintln!(
        "a 3 s drag: {rate:.1} new pictures a second at the client; the worker used {:.1} % of a core",
        100.0 * cpu / wall.as_secs_f64()
    );

    // Still, but watched: the worker's cost of an editor that does not change.
    let (still, cpu) = (Instant::now(), worker_cpu());
    while still.elapsed() < Duration::from_secs(2) {
        rig.block();
        for (_, id, _) in stream.take() {
            if id == waiting {
                waiting = rig.ask(PluginRequest::Picture { fx, full: false });
            }
        }
    }
    eprintln!(
        "a still editor, watched: the worker used {:.1} % of a core",
        100.0 * (worker_cpu() - cpu) / still.elapsed().as_secs_f64()
    );

    // Single steps: the time from the input to the first picture that changed.
    let mut delays = Vec::new();
    for step in 0..20_i16 {
        // Let the pictures of the last step pass.
        let settle = Instant::now() + Duration::from_millis(150);
        while Instant::now() < settle {
            rig.block();
            for (_, id, _) in stream.take() {
                if id == waiting {
                    waiting = rig.ask(PluginRequest::Picture { fx, full: false });
                }
            }
        }
        let sent = Instant::now();
        let offset = if step % 2 == 0 { 15 } else { -15 };
        let to = EditorInput::Move {
            x: x - offset,
            y: y + offset,
        };
        let _ = rig.ask(PluginRequest::Input(fx, to));
        let deadline = sent + Duration::from_secs(1);
        let delay = loop {
            assert!(Instant::now() < deadline, "no picture of the step in 1 s");
            rig.block();
            let mut changed = false;
            for (_, id, response) in stream.take() {
                if id == waiting {
                    changed |=
                        matches!(response, Response::Picture(picture) if !picture.rects.is_empty());
                    waiting = rig.ask(PluginRequest::Picture { fx, full: false });
                }
            }
            if changed {
                break sent.elapsed();
            }
        };
        delays.push(delay);
    }
    rig.input(button(x + 15, y - 15, false));
    // Open but not watched: the relay hangs up, and the worker pictures nothing.
    let stopped = rig.ask(PluginRequest::StopPicture);
    let _ = rig.answer(stopped);
    let (unwatched, cpu) = (Instant::now(), worker_cpu());
    while unwatched.elapsed() < Duration::from_secs(2) {
        rig.block();
    }
    eprintln!(
        "an open editor, not watched: the worker used {:.1} % of a core (audio too)",
        100.0 * (worker_cpu() - cpu) / unwatched.elapsed().as_secs_f64()
    );
    delays.sort();
    let (median, max) = (delays[delays.len() / 2], delays[delays.len() - 1]);
    eprintln!("input to the picture that shows it: median {median:?}, max {max:?}");
    let after = rig.report();
    eprintln!("from the start: {start:?}\nafter: {after:?}");
    assert_eq!(
        (after.misses, after.fallbacks, after.replacements),
        (start.misses, start.fallbacks, start.replacements),
        "the streamed editor cost the rack blocks"
    );
    assert!(rate >= 25.0, "only {rate:.1} pictures a second");
    assert!(
        median < Duration::from_millis(50),
        "late pictures: {median:?}"
    );
}

/// Spec: a VSTGUI editor (Core Graphics) streams hidden and the rack plays on.
#[test]
#[ignore = "opens again.vst3's editor, hidden; needs the hidden-editor helpers"]
fn a_hidden_vstgui_editor_plays_on() {
    let bundle = var("HOME").join("Library/Audio/Plug-Ins/VST3/again.vst3");
    hidden_editor_plays_on(&bundle, "AGain");
}

/// Spec: an OpenGL editor streams hidden (the window server pictures it)
/// and the rack plays on.
#[test]
#[ignore = "opens ZamComp's editor, hidden; needs the hidden-editor helpers and LAMBDA_TEST_VST3"]
fn a_hidden_opengl_editor_plays_on() {
    let bundle = var("LAMBDA_TEST_VST3").join("ZamComp.vst3");
    hidden_editor_plays_on(&bundle, "ZamComp");
}

/// Spec: a JUCE editor that links OpenGL and Metal (`FETish`, the plug-in of
/// the first Mac report) streams hidden and the rack plays on.
#[test]
#[ignore = "opens FETish's editor, hidden; needs the hidden-editor helpers and FETish"]
fn a_hidden_juce_editor_plays_on() {
    hidden_editor_plays_on(
        Path::new("/Library/Audio/Plug-Ins/VST3/FETish.vst3"),
        "FETish",
    );
}

/// Spec: an editor opens soon (architecture section 8.9, "Streamed
/// editors"). From the open request to the first drawn picture at a client
/// that asks for pictures once it sees `Open`, as a page does: the first open
/// after the worker starts within 1 s (about 0.2 s for `AGain` on an M4 Pro),
/// and each later open, 200 ms after the last close, within 300 ms (median
/// of 5; about 60 ms, and about 735 ms when the worker waited 1 s before it
/// connected again). The rack plays on with no new miss. It prints each time.
#[test]
#[ignore = "opens again.vst3's editor, hidden; needs the hidden-editor helpers"]
fn an_editor_opens_soon() {
    let bundle = var("HOME").join("Library/Audio/Plug-Ins/VST3/again.vst3");
    let mut rig = Rig::start(&bundle, "AGain");
    let start = rig.report();
    let fx = rig.fx;
    let stream = rig.handle.stream().unwrap().clone();
    let mut handle = rig.handle.clone();
    let mut times = Vec::new();
    for _ in 0..6 {
        let opened = Instant::now();
        // As the control loop does for `OpenEditor`.
        assert!(rig.handle.editor(fx, true));
        stream.hold(CLIENT, fx);
        rig.until("the open editor", |_| {
            (handle.live(fx, u64::MAX)).is_some_and(|(live, _)| live.editor == EditorState::Open)
        });
        let mut waiting = rig.ask(PluginRequest::Picture { fx, full: true });
        let mut rgb = Vec::new();
        let drawn_after = loop {
            assert!(
                opened.elapsed() < Duration::from_secs(10),
                "no drawn picture"
            );
            rig.block();
            let mut done = false;
            for (_, id, response) in stream.take() {
                if id != waiting {
                    continue;
                }
                if let Response::Picture(picture) = response {
                    let editor = picture.windows[0];
                    let size = usize::from(editor.width) * usize::from(editor.height) * 3;
                    rgb.resize(size, 0);
                    paint(&mut rgb, &picture);
                    done |= drawn(&rgb);
                }
                waiting = rig.ask(PluginRequest::Picture { fx, full: false });
            }
            if done {
                break opened.elapsed();
            }
        };
        times.push(drawn_after);
        // As the control loop does for `CloseEditor`, and a page that goes.
        assert!(rig.handle.editor(fx, false));
        stream.release(fx);
        let stopped = rig.ask(PluginRequest::StopPicture);
        let _ = rig.answer(stopped);
        rig.until("the closed editor", |_| {
            (handle.live(fx, u64::MAX)).is_some_and(|(live, _)| live.editor == EditorState::Closed)
        });
        let pause = Instant::now();
        while pause.elapsed() < Duration::from_millis(200) {
            rig.block();
        }
    }
    let after = rig.report();
    eprintln!("from the open request to the first drawn picture: {times:?}");
    assert_eq!(
        (after.misses, after.fallbacks, after.replacements),
        (start.misses, start.fallbacks, start.replacements),
        "an editor that opened cost the rack blocks"
    );
    let first = times.remove(0);
    times.sort();
    assert!(
        first < Duration::from_secs(1),
        "the first open took {first:?}"
    );
    assert!(
        times[times.len() / 2] < Duration::from_millis(300),
        "later opens took {times:?}"
    );
}
