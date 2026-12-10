//! Measures the control path of plug-in racks: what an operator waits for
//! when a show loads its plug-ins and when a value, a state or a window
//! changes. The audio path has its own measurement (`plugins check`, the
//! worker's time for a block).
//!
//! It needs no audio device. Like `plugins check`, it runs the offline
//! engine with the real supervisor and workers, paced in real time: one
//! engine for each rack, all on one thread. It scans only `DIR`; Windows
//! plug-ins come from `SUPERPOSITION_WINDOWS_VST3_PATH`, as for `serve`.
//!
//! ```sh
//! nix develop .#plugins -c cargo run --release -p lambda-host \
//!     --example plugin_control -- $LAMBDA_TEST_VST3 --racks 8
//! ```
//!
//! Options: `--racks N` (racks of each plug-in at the same time, default
//! 1), `--values K` (value writes in the write step, default 200),
//! `--block FRAMES` (default 64), `--plugin NAME` (only plug-ins whose name
//! holds `NAME`), `--platform native|windows`, and `--data DIR` (keep the
//! catalogue and the Wine prefix there, as an engine does between starts;
//! without it the data directory is new and is removed at the end).
//!
//! First it prints the first scan (with `--data` and a catalogue from an
//! earlier run, that is what an engine start waits for) and a scan again.
//! Then for each plug-in, in milliseconds:
//!
//! - `load`: from the show to every rack playing the plug-in;
//! - `listed`: from the show to the live parameter list of every instance;
//! - `writes`: `K` value writes and one state save after them, which
//!   returns when the worker has every value;
//! - `save`: one state save (the median of 9);
//! - `text`: from a value write to the plug-in's display text of it (the
//!   median and the largest of 20);
//! - `open`, `close`: the editor window, when the host shows editors;
//! - `racks`: the misses and faults of the racks during these steps, and
//!   after them each note of the supervisor (a replaced worker, a
//!   quarantine).
//!
//! `load` has the resolution of one block. The other times are taken on a
//! control thread while the racks play. With many racks the one pacing
//! thread is late for some blocks, and those racks miss: that is the
//! example's limit, not the host's.

use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::plan::BlockFrames;
use lambda_engine::rack::RackHost;
use lambda_host::plugins::check::{Paced, rack_show};
use lambda_host::plugins::{PluginHost, Plugins, SupervisorConfig, helper_dir};
use lambda_model::{FxId, PluginPlatform, PluginRef, SampleRate};
use lambda_protocol::{EditorState, RackState};

/// The longest wait for one step.
const LIMIT: Duration = Duration::from_mins(1);

struct Options {
    folder: PathBuf,
    racks: usize,
    values: usize,
    block: BlockFrames,
    plugin: Option<String>,
    platform: Option<PluginPlatform>,
    data: Option<PathBuf>,
}

fn main() -> ExitCode {
    match options().and_then(|options| run(&options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("plugin_control: {error}");
            ExitCode::FAILURE
        }
    }
}

fn options() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let folder = args.next().ok_or(
        "usage: plugin_control DIR [--racks N] [--values K] [--block FRAMES] [--plugin NAME] \
         [--platform native|windows] [--data DIR]",
    )?;
    let mut options = Options {
        folder: PathBuf::from(folder),
        racks: 1,
        values: 200,
        block: BlockFrames::new(64).ok_or("64 frames is a block size")?,
        plugin: None,
        platform: None,
        data: None,
    };
    while let Some(option) = args.next() {
        let value = args.next().ok_or(format!("{option} needs a value"))?;
        let number = || {
            value
                .parse::<u16>()
                .map_err(|_| format!("{option} needs a number"))
        };
        match option.as_str() {
            "--racks" => options.racks = usize::from(number()?),
            "--values" => options.values = usize::from(number()?),
            "--block" => {
                options.block = BlockFrames::new(number()?).ok_or("--block is not a block size")?;
            }
            "--plugin" => options.plugin = Some(value),
            "--data" => options.data = Some(PathBuf::from(value)),
            "--platform" => {
                options.platform = Some(match value.as_str() {
                    "native" => PluginPlatform::Native,
                    "windows" => PluginPlatform::Windows,
                    _ => return Err("--platform is native or windows".into()),
                });
            }
            _ => return Err(format!("unknown option {option}")),
        }
    }
    Ok(options)
}

fn run(options: &Options) -> Result<(), String> {
    let temporary =
        std::env::temp_dir().join(format!("lambda-plugin-control-{}", std::process::id()));
    let data = options.data.as_ref().unwrap_or(&temporary);
    let dir = data.join("plugins");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let started = Instant::now();
    let host = PluginHost::start(SupervisorConfig {
        helpers: helper_dir(),
        folders: Some(vec![options.folder.clone()]),
        dir,
        #[cfg(target_os = "linux")]
        cores: Vec::new(),
        #[cfg(target_os = "linux")]
        vm: None,
        window_cap: None,
    })
    .map_err(|error| error.to_string())?;
    let mut handle = host.handle();
    // The first scan can prepare a Wine prefix, which takes minutes.
    wait(Duration::from_mins(10), || handle.scanned())?;
    println!("scan (first)  {:9.2} ms", millis(started.elapsed()));
    let started = Instant::now();
    let scan = handle.rescan();
    wait(LIMIT, || handle.scans() >= scan)?;
    println!("scan (again)  {:9.2} ms", millis(started.elapsed()));

    let plugins: Vec<PluginRef> = (handle.catalog().into_iter())
        .filter(|plugin| {
            (options.platform).is_none_or(|platform| plugin.platform == platform)
                && (options.plugin.as_deref()).is_none_or(|name| plugin.name.contains(name))
        })
        .collect();
    if plugins.is_empty() {
        return Err(format!("no plug-in to measure: {:?}", handle.notes(0)));
    }
    let mut result = Ok(());
    for plugin in &plugins {
        println!(
            "\n{} ({:?}), {} racks, {} frames",
            plugin.name,
            plugin.platform,
            options.racks,
            options.block.get()
        );
        let from = handle.notes(0).len();
        if let Err(error) = measure(&handle, plugin, options) {
            println!("  failed: {error}");
            result = Err(format!("{} failed", plugin.name));
        }
        // What the supervisor said meanwhile: a replaced worker, a quarantine.
        for note in handle.notes(from) {
            println!("  note: {note}");
        }
    }
    drop(host);
    if options.data.is_none() {
        let _ = std::fs::remove_dir_all(temporary);
    }
    result
}

/// The racks of one plug-in: one paced engine for each, all on this thread.
struct Racks {
    engines: Vec<(Paced, FxId)>,
    input: Vec<f32>,
}

impl Racks {
    /// Renders one block of each engine, each when it is due.
    fn play(&mut self) {
        for (paced, _) in &mut self.engines {
            paced.block([&self.input, &self.input]);
        }
    }

    /// Plays until `done`, and returns how long that took.
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> Result<Duration, String> {
        let started = Instant::now();
        loop {
            self.play();
            if done(self) {
                return Ok(started.elapsed());
            }
            if started.elapsed() > LIMIT {
                return Err(format!("no result in {} s", LIMIT.as_secs()));
            }
        }
    }

    /// Plays while `work` runs on another thread, and returns its result.
    fn during<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        let work = thread::spawn(work);
        self.until(|_| work.is_finished())?;
        work.join()
            .map_err(|_| "the control thread failed".to_owned())
    }

    fn fx(&self) -> Vec<FxId> {
        self.engines.iter().map(|(_, fx)| *fx).collect()
    }
}

fn measure(handle: &Plugins, plugin: &PluginRef, options: &Options) -> Result<(), String> {
    let rate = SampleRate::try_from(48_000).map_err(|_| "48 kHz is a rate")?;
    let started = Instant::now();
    let engines = (0..options.racks)
        .map(|_| {
            let (show, fx) = rack_show(plugin.clone(), rate);
            Paced::start(handle, show, options.block).map(|paced| (paced, fx))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut racks = Racks {
        engines,
        input: vec![0.1; options.block.frames()],
    };
    let fx = racks.fx();
    let listed = {
        let (mut live, fx) = (handle.clone(), fx.clone());
        let listed =
            move || (fx.iter()).all(|fx| live.live(*fx, 0).is_some_and(|(live, _)| live.params));
        thread::spawn(move || poll(listed).map(|_| started.elapsed()))
    };
    let running = |racks: &mut Racks| {
        (racks.engines.iter()).all(|(paced, _)| {
            paced
                .rack()
                .is_some_and(|rack| rack.state == RackState::Running)
        })
    };
    racks.until(running)?;
    println!("  load    {:9.2} ms", millis(started.elapsed()));
    let result = steps(handle, plugin, options, &mut racks, &fx, listed);
    let (misses, faults) = (racks.engines.iter())
        .filter_map(|(paced, _)| paced.rack())
        .fold((0, 0), |(misses, faults), rack| {
            (misses + rack.misses, faults + rack.faults)
        });
    println!("  racks   {misses} misses, {faults} faults");
    result
}

/// The steps after the load.
fn steps(
    handle: &Plugins,
    plugin: &PluginRef,
    options: &Options,
    racks: &mut Racks,
    fx: &[FxId],
    listed: thread::JoinHandle<Result<Duration, String>>,
) -> Result<(), String> {
    racks.until(|_| listed.is_finished())?;
    let listed = listed.join().map_err(|_| "the control thread failed")??;
    let first = fx[0];
    let params = handle.clone().params(first, plugin).unwrap_or_default();
    println!(
        "  listed  {:9.2} ms  ({} parameters)",
        millis(listed),
        params.len()
    );

    let Some(param) = (params.iter())
        .find(|param| !param.read_only && !param.hidden && !param.bypass && param.steps == 0)
        .map(|param| param.id)
    else {
        println!("  no continuous parameter to write");
        return Ok(());
    };
    let count = options.values;
    let mut control = handle.clone();
    let writes = racks.during(move || {
        let started = Instant::now();
        for index in 0..count {
            control.set_value(first, param, value(index));
        }
        control.save_state(first).map(|_| started.elapsed())
    })?;
    match writes {
        Some(time) => {
            println!(
                "  writes  {:9.2} ms  ({count} values and a save)",
                millis(time)
            );
        }
        None => println!("  writes  the worker saved no state after them"),
    }

    let mut control = handle.clone();
    let mut saves = racks.during(move || {
        (0..9)
            .filter_map(|_| {
                let started = Instant::now();
                control.save_state(first).map(|_| started.elapsed())
            })
            .collect::<Vec<_>>()
    })?;
    saves.sort();
    match saves.get(saves.len() / 2) {
        Some(save) => println!("  save    {:9.2} ms", millis(*save)),
        None => println!("  save    the worker saved no state"),
    }

    let mut texts = Vec::new();
    for index in 0..20 {
        let mut handle = handle.clone();
        texts.push(racks.during(move || {
            let (_, mark) = handle
                .live(first, 0)
                .ok_or("the instance has no live state")?;
            handle.set_value(first, param, value(index + 1));
            // A plug-in can keep another value than the one written (a step,
            // a limit), so the text's value is not compared.
            poll(|| {
                (handle.live(first, mark))
                    .is_some_and(|(live, _)| live.texts.iter().any(|text| text.id == param))
            })
        })??);
    }
    texts.sort();
    println!(
        "  text    {:9.2} ms  (largest {:.2})",
        millis(texts[texts.len() / 2]),
        millis(texts[texts.len() - 1])
    );

    editor(racks, handle, first)
}

/// The value of write `index`: every write differs from the one before.
fn value(index: usize) -> f32 {
    if index.is_multiple_of(2) { 0.25 } else { 0.75 }
}

/// Opens and closes the editor window, when the host shows it.
fn editor(racks: &mut Racks, handle: &Plugins, fx: FxId) -> Result<(), String> {
    let state = move |handle: &mut Plugins| handle.live(fx, u64::MAX).map(|(live, _)| live.editor);
    let mut opener = handle.clone();
    if !opener.editor(fx, true) {
        println!("  no editor");
        return Ok(());
    }
    let (open, last) = racks.during(move || {
        let mut last = None;
        let open = poll(|| {
            last = state(&mut opener);
            matches!(
                last,
                Some(EditorState::Open | EditorState::OnScreen | EditorState::Failed(_))
            )
        });
        (open, last)
    })?;
    if let Some(EditorState::Failed(reason)) = last {
        println!("  open failed: {reason}");
        return Ok(());
    }
    println!("  open    {:9.2} ms", millis(open?));
    let mut closer = handle.clone();
    closer.editor(fx, false);
    let close =
        racks.during(move || poll(|| state(&mut closer) == Some(EditorState::Closed)))??;
    println!("  close   {:9.2} ms", millis(close));
    Ok(())
}

/// Asks `done` until it is true, with a short sleep between, and returns
/// how long that took. For a control thread: the racks play meanwhile.
fn poll(mut done: impl FnMut() -> bool) -> Result<Duration, String> {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > LIMIT {
            return Err(format!("no result in {} s", LIMIT.as_secs()));
        }
        thread::sleep(Duration::from_micros(10));
    }
    Ok(started.elapsed())
}

/// Waits until `done`, for at most `limit`.
fn wait(limit: Duration, mut done: impl FnMut() -> bool) -> Result<(), String> {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > limit {
            return Err(format!("no result in {} s", limit.as_secs()));
        }
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

fn millis(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}
