//! The live state of a native plug-in on Linux, with Superposition's real
//! worker (architecture section 8.9, "Live state" and "Editors"): the live
//! parameter list and display texts, and the plug-in's window on the
//! supervisor's private Xvfb display. Nobody sees that display, and the
//! host reports no editor capability on Linux; this test drives the
//! supervisor's `RackHost` directly, with no engine and no audio, so the
//! worker idles and is never replaced.
//!
//! It needs the `plugins` dev shell, which sets `LAMBDA_PLUGIN_HELPERS`
//! and `LAMBDA_TEST_VST3` (native `ZamComp.vst3`, which has an editor, and
//! `LambdaTestFx.vst3`), and puts `Xvfb` on `PATH`. The supervisor scans
//! only that folder, and gets only the native helpers, so it prepares no
//! Wine prefix.
#![cfg(target_os = "linux")]

#[allow(dead_code, reason = "this test starts no private jackd")]
mod support;

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::plan::BlockFrames;
use lambda_engine::rack::{RackHost, RackSpec};
use lambda_host::plugins::{PluginHost, Plugins, SupervisorConfig};
use lambda_model::{
    ChannelId, FxId, FxInstance, PluginPlatform, PluginRef, SampleRate, StripRef, Width,
};
use lambda_protocol::{EditorState, PluginLive};
use support::{DataRoot, wait_long};

/// Long enough for a scan, a worker start or a window.
const EVENT: Duration = Duration::from_secs(30);

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set: run in `nix develop .#plugins`"))
        .into()
}

/// A helper directory with the native worker and scanner only.
fn native_helpers(data: &Path) -> PathBuf {
    let helpers = var("LAMBDA_PLUGIN_HELPERS");
    let dir = data.join("helpers");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["sp-plugin-worker", "sp-plugin-scanner"] {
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

/// Spec: a running native plug-in gives its live parameter list and its
/// own display texts, and a new text after a value change. Its window opens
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
