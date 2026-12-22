//! The change from the x86-64 baseline build to the x86-64-v3 (AVX2) build.
//!
//! A package holds two builds of the engine: `lambda-engine` runs on every
//! x86-64 CPU, and `lambda-engine-v3` beside it needs AVX2. Both give the
//! same output bits. The choice is made once, for the whole program: a
//! `#[target_feature]` function changes only the code that inlines into it,
//! and the kernels and the mix code are not one inlined function.

use std::arch::is_x86_feature_detected;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// Runs `lambda-engine-v3` in place of this program, with the same process
/// ID, arguments and environment, if this CPU can run it and the file is
/// beside this binary. Otherwise it returns, and this build runs.
///
/// Call it first in `main`: `exec` keeps no thread and no state.
pub(crate) fn use_v3_build() {
    if !runs_v3() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let v3 = exe.with_file_name("lambda-engine-v3");
    if !v3.is_file() {
        return;
    }
    let mut arguments = std::env::args_os();
    let mut command = Command::new(&v3);
    if let Some(name) = arguments.next() {
        command.arg0(name);
    }
    // `exec` returns only when it fails.
    let error = command.args(arguments).exec();
    eprintln!(
        "Cannot run {}: {error}. This engine runs without AVX2.",
        v3.display()
    );
}

/// True if this CPU and OS have every feature that rustc can use for
/// `-C target-cpu=x86-64-v3` (`rustc --print cfg -C target-cpu=x86-64-v3`).
fn runs_v3() -> bool {
    is_x86_feature_detected!("avx")
        && is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("bmi1")
        && is_x86_feature_detected!("bmi2")
        && is_x86_feature_detected!("cmpxchg16b")
        && is_x86_feature_detected!("f16c")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("lzcnt")
        && is_x86_feature_detected!("movbe")
        && is_x86_feature_detected!("popcnt")
        && is_x86_feature_detected!("sse3")
        && is_x86_feature_detected!("sse4.1")
        && is_x86_feature_detected!("sse4.2")
        && is_x86_feature_detected!("ssse3")
        && is_x86_feature_detected!("xsave")
}
