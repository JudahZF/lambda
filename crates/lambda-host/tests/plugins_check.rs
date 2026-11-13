//! The plug-in compatibility check (`lambda-engine plugins check`;
//! architecture section 8.9, "Compatibility check") on the test plug-ins,
//! with Superposition's real workers and no audio device.
//!
//! The test needs the `plugins` dev shell, which sets
//! `LAMBDA_PLUGIN_HELPERS` and `LAMBDA_TEST_VST3` (native
//! `LambdaTestFx.vst3` and `ZamComp.vst3`; on Linux also Xvfb and the window
//! streamer for the editor). The checked folder holds links to those
//! bundles and one broken bundle, so the scan visits nothing else.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::Duration;

use lambda_engine::plan::BlockFrames;
use lambda_host::plugins::check::{self, CheckConfig, PluginReport, Report, Status};
use lambda_model::SampleRate;

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set: run in `nix develop .#plugins`"))
        .into()
}

fn entry<'a>(report: &'a Report, name: &str) -> &'a PluginReport {
    (report.plugins.iter())
        .find(|entry| {
            entry
                .plugin
                .as_ref()
                .is_some_and(|plugin| plugin.name == name)
        })
        .unwrap_or_else(|| panic!("{name} is not in the report:\n{}", report.table()))
}

/// Spec (A5): the check lists every test plug-in. Lambda Test FX passes
/// each step: the load, a block of audio, a latency of 0, a state under the
/// limit, a save and restore that gives the same output back (its gain
/// moves in between), and the block time at each block size; it has no
/// editor. `ZamComp`'s editor opens and closes on the private display
/// (Linux). A broken bundle fails at the scan, and the run goes on. The
/// JSON report has the documented shape.
#[test]
#[ignore = "requires the plug-in helpers and the test plug-ins (nix develop .#plugins)"]
fn the_check_reports_each_test_plugin_and_a_broken_bundle_without_stopping() {
    let folder = std::env::temp_dir().join(format!("lambda-check-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(folder.join("Broken.vst3")).unwrap();
    let test = var("LAMBDA_TEST_VST3");
    let mut bundles = Vec::new();
    for bundle in std::fs::read_dir(&test).unwrap().flatten() {
        if bundle.path().extension().is_some_and(|ext| ext == "vst3") {
            std::os::unix::fs::symlink(bundle.path(), folder.join(bundle.file_name())).unwrap();
            bundles.push(std::fs::canonicalize(bundle.path()).unwrap());
        }
    }
    assert!(
        !bundles.is_empty(),
        "no test plug-ins in {}",
        test.display()
    );

    let blocks = [128, 64].map(|frames| BlockFrames::new(frames).unwrap());
    let mut progress = 0;
    let report = check::run(
        &CheckConfig {
            folder: folder.clone(),
            helpers: var("LAMBDA_PLUGIN_HELPERS"),
            rate: SampleRate::Hz48000,
            blocks: blocks.to_vec(),
            block_count: 500,
            timeout: Duration::from_mins(2),
        },
        |_| progress += 1,
    )
    .expect("the check runs");
    let table = report.table();
    println!("{table}");
    let _ = std::fs::remove_dir_all(&folder);
    assert_eq!(progress, report.plugins.len());

    // Every test bundle, and the broken one, has an entry.
    for bundle in &bundles {
        assert!(
            report.plugins.iter().any(|entry| entry.bundle == *bundle),
            "{} is not in the report:\n{table}",
            bundle.display()
        );
    }
    let broken = (report.plugins.iter())
        .find(|entry| entry.bundle.ends_with("Broken.vst3"))
        .unwrap_or_else(|| panic!("the broken bundle is not in the report:\n{table}"));
    assert!(broken.plugin.is_none(), "{broken:?}");
    assert_ne!(broken.scan.outcome, "supported", "{broken:?}");
    assert_eq!(broken.load.status, Status::Fail, "{broken:?}");

    let good = entry(&report, "Lambda Test FX");
    let passed = |what: &str, status: Status| assert_eq!(status, Status::Pass, "{what}: {good:#?}");
    assert_eq!(good.scan.outcome, "supported");
    assert!(!good.scan.quarantined);
    passed("load", good.load.status);
    passed("audio", good.audio.status);
    assert_eq!(good.latency_frames, Some(0));
    passed("state", good.state.step.status);
    assert_eq!(good.state.over_limit, Some(false));
    assert!(good.state.bytes.is_some_and(|bytes| bytes > 0));
    passed("round trip", good.round_trip.step.status);
    assert_eq!(good.round_trip.param.as_deref(), Some("Gain"));
    assert_eq!(good.editor.status, Status::Skip, "{good:#?}");
    // Times depend on the load of the machine; the test asserts only that
    // each block size ran and was timed.
    assert_eq!(
        (good.timing.iter())
            .map(|timing| timing.block)
            .collect::<Vec<_>>(),
        [128, 64]
    );
    for timing in &good.timing {
        assert_ne!(timing.step.status, Status::Skip, "{timing:?}");
        assert!(timing.blocks > 0 && timing.max_us > 0.0, "{timing:?}");
        assert!(
            timing.p99_us <= timing.max_us && timing.window_us > 0.0,
            "{timing:?}"
        );
    }

    let zam = entry(&report, "ZamComp");
    assert_eq!(zam.load.status, Status::Pass, "{zam:#?}");
    #[cfg(target_os = "linux")]
    assert_eq!(zam.editor.status, Status::Pass, "{zam:#?}");

    assert_json_shape(&report);
}

/// The JSON report has the documented keys and values.
fn assert_json_shape(report: &Report) {
    let json: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(report).unwrap()).expect("the report is JSON");
    assert_eq!(json["format"], check::REPORT_FORMAT);
    assert_eq!(json["lambda"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json["rate"], 48_000);
    assert_eq!(
        json["state_limit_bytes"],
        lambda_model::MAX_PLUGIN_STATE_BYTES
    );
    assert!(
        json["superposition"]
            .as_str()
            .is_some_and(|rev| rev.len() == 40)
    );
    let plugins = json["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), report.plugins.len());
    let first = &plugins[0];
    for key in [
        "bundle",
        "scan",
        "load",
        "audio",
        "state",
        "round_trip",
        "editor",
        "timing",
    ] {
        assert!(first.get(key).is_some(), "no {key} in {first}");
    }
    assert!(first["load"]["status"].is_string());
}
