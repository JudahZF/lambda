//! Renders and checks Lambda DSP reference vectors.

use std::{ffi::OsStr, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let Some(command) = arguments.next() else {
        eprintln!("usage: lambda-vectors <generate|check> [directory]");
        return ExitCode::FAILURE;
    };
    if command == "--help" || command == "-h" {
        println!(
            "usage: lambda-vectors <generate|check> [directory]\nDefault directory: workspace spec/vectors"
        );
        return ExitCode::SUCCESS;
    }
    let directory = arguments.next().map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/vectors"),
        PathBuf::from,
    );
    if arguments.next().is_some() {
        eprintln!("usage: lambda-vectors <generate|check> [directory]");
        return ExitCode::FAILURE;
    }
    let result = if command == OsStr::new("generate") {
        lambda_vectors::generate(&directory).map(|files| {
            let bytes: usize = files.iter().map(|file| file.bytes.len()).sum();
            println!(
                "generated {} files ({bytes} bytes) in {}",
                files.len(),
                directory.display()
            );
        })
    } else if command == OsStr::new("check") {
        lambda_vectors::check(&directory)
            .map(|()| println!("reference vectors match in {}", directory.display()))
    } else {
        eprintln!("usage: lambda-vectors <generate|check> [directory]");
        return ExitCode::FAILURE;
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
