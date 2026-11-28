//! Deterministic DSP reference vectors and their versioned CBOR files.

mod automix;
mod base;
mod data;
mod fx;
mod generator;
mod preamp_model;
mod stimulus;
mod surround;

use std::{
    fs,
    path::{Path, PathBuf},
};

use data::Bundle;

/// A rendered CBOR file. Audio is losslessly packed binary32 data.
#[derive(Debug, PartialEq, Eq)]
pub struct RenderedFile {
    /// The file name within the vector directory.
    pub name: String,
    /// The exact file contents.
    pub bytes: Vec<u8>,
}

/// A render, storage or comparison error.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The built-in block size was not accepted by the DSP configuration.
    #[error("invalid DSP block size")]
    InvalidConfig,
    /// The FX kind has no kernel in `lambda-dsp` (a hosted plug-in).
    #[error("FX kind has no kernel")]
    NoKernel,
    /// A built-in parameter point is outside its descriptor range.
    #[error("invalid parameter point for ID {0}")]
    InvalidParameter(u16),
    /// A case cannot be represented by a 32-bit frame count.
    #[error("vector has too many frames")]
    TooManyFrames,
    /// A CBOR record could not be encoded.
    #[error("CBOR encoding failed: {0}")]
    Encoding(String),
    /// A file operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory involved.
        path: PathBuf,
        /// The operating system error.
        #[source]
        source: std::io::Error,
    },
    /// A stored file is not the regenerated file, or is an unexpected CBOR file.
    #[error("reference vector differs: {0}")]
    Difference(PathBuf),
}

/// Renders every kind, the base operations, the signal generator, the bus
/// formats, the automixer and the preamp model without writing to disk.
///
/// # Errors
/// Returns an error if a built-in case or its encoding is invalid.
pub fn render() -> Result<Vec<RenderedFile>, Error> {
    let mut bundles = vec![base::render()?, base::render_channel_delay()?];
    for kind in lambda_dsp::FxKind::KERNELS {
        bundles.push(fx::render(kind)?);
    }
    bundles.push(generator::render()?);
    bundles.push(surround::render()?);
    bundles.push(automix::render()?);
    bundles.push(preamp_model::render()?);
    let mut files = Vec::with_capacity(bundles.len() + 1);
    for (name, mut bundle) in bundles {
        files.push(encode(&name, &mut bundle)?);
    }
    files.push(RenderedFile {
        name: "README.md".to_owned(),
        bytes: include_bytes!("../vector-format.md").to_vec(),
    });
    Ok(files)
}

fn encode(name: &str, bundle: &mut Bundle) -> Result<RenderedFile, Error> {
    bundle.deduplicate_audio()?;
    let bytes = minicbor::to_vec(bundle).map_err(|error| Error::Encoding(error.to_string()))?;
    Ok(RenderedFile {
        name: format!("{name}.cbor"),
        bytes,
    })
}

/// Writes the current reference files to `directory`. Leaves unrelated files alone.
///
/// # Errors
/// Returns a render error or the first file error.
pub fn generate(directory: &Path) -> Result<Vec<RenderedFile>, Error> {
    let files = render()?;
    fs::create_dir_all(directory).map_err(|source| Error::Io {
        path: directory.to_owned(),
        source,
    })?;
    for file in &files {
        let path = directory.join(&file.name);
        fs::write(&path, &file.bytes).map_err(|source| Error::Io { path, source })?;
    }
    Ok(files)
}

/// Regenerates in memory and checks every byte, including the format document.
///
/// # Errors
/// Returns an error for a missing, changed or unexpected CBOR file. Does not write.
pub fn check(directory: &Path) -> Result<(), Error> {
    let files = render()?;
    for file in &files {
        let path = directory.join(&file.name);
        let bytes = fs::read(&path).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        if bytes != file.bytes {
            return Err(Error::Difference(path));
        }
    }
    let entries = fs::read_dir(directory).map_err(|source| Error::Io {
        path: directory.to_owned(),
        source,
    })?;
    let mut unexpected = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|source| Error::Io {
                path: directory.to_owned(),
                source,
            })?
            .path();
        if path.extension().is_some_and(|ext| ext == "cbor")
            && !files.iter().any(|file| {
                path.file_name()
                    .is_some_and(|name| name == file.name.as_str())
            })
        {
            unexpected.push(path);
        }
    }
    unexpected.sort();
    if let Some(path) = unexpected.into_iter().next() {
        return Err(Error::Difference(path));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct TempDirectory(PathBuf);

    impl TempDirectory {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "lambda-vectors-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("create isolated test directory");
            Self(path)
        }
    }

    impl Drop for TempDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn unpack(plane: &data::Plane) -> Vec<f32> {
        let bytes = miniz_oxide::inflate::decompress_to_vec_zlib(&plane.zlib_f32_le)
            .expect("lossless audio decompression");
        let count = plane.samples as usize;
        assert_eq!(bytes.len(), count * 4);
        let mut previous = 0_u32;
        (0..count)
            .map(|index| {
                let delta =
                    u32::from_le_bytes(std::array::from_fn(|lane| bytes[lane * count + index]));
                previous ^= delta;
                f32::from_bits(previous)
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        let count = u32::try_from(samples.len()).expect("bounded measurement window");
        (samples
            .iter()
            .map(|&sample| f64::from(sample).powi(2))
            .sum::<f64>()
            / f64::from(count))
        .sqrt()
    }

    #[test]
    fn reference_traces_satisfy_declared_measurements() {
        for file in render().expect("render files").into_iter().filter(|file| {
            Path::new(&file.name)
                .extension()
                .is_some_and(|extension| extension == "cbor")
        }) {
            let bundle: Bundle = minicbor::decode(&file.bytes).expect("decode reference bundle");
            for case in &bundle.cases {
                // The generator has no input; its checks are sample checks.
                let Some(first) = case.input.first() else {
                    continue;
                };
                let input =
                    unpack(&bundle.audio[first.reference.expect("input table index") as usize]);
                let output = unpack(
                    &bundle.audio[case.expected[0].reference.expect("output table index") as usize],
                );
                for check in &case.checks {
                    verify_measurement(bundle.kind, case, &input, &output, check);
                }
            }
        }
    }

    /// The ideal response of a settled case, for the kinds that have one.
    fn response_target(kind: u16, case: &data::Case) -> Option<f64> {
        let parameter = |id| {
            case.parameters
                .iter()
                .find(|parameter| parameter.id == id)
                .expect("declared parameter")
                .value
        };
        match kind {
            1 => Some(
                f64::from(parameter(3))
                    * if parameter(1).to_bits() == 0 {
                        1.0
                    } else {
                        0.5
                    },
            ),
            2 => Some(-10.0 * 2.0_f64.log10()),
            8 => Some(-8.9691),
            _ => None,
        }
    }

    fn verify_measurement(
        kind: u16,
        case: &data::Case,
        input: &[f32],
        output: &[f32],
        check: &data::Check,
    ) {
        use data::Check;
        match *check {
            Check::ResponseDb {
                first_frame,
                frames,
                tolerance_db,
                ..
            } => {
                assert!(
                    first_frame >= case.expected_first_frame && first_frame + frames <= case.frames
                );
                let first = (first_frame - case.expected_first_frame) as usize;
                let count = frames as usize;
                let Some(target) = response_target(kind, case) else {
                    return;
                };
                let gain_db = 20.0
                    * (rms(&output[first..first + count])
                        / rms(&input[first_frame as usize..(first_frame + frames) as usize]))
                    .log10();
                assert!(
                    (gain_db - target).abs() <= f64::from(tolerance_db),
                    "{}: response {gain_db} vs {target}",
                    case.name
                );
            }
            Check::ReductionDb {
                first_frame,
                frames,
                target_db,
                tolerance_db,
            } => {
                for n in first_frame..first_frame + frames {
                    let reduction = -20.0
                        * (f64::from(output[(n - case.expected_first_frame) as usize])
                            / f64::from(input[n as usize]))
                        .abs()
                        .log10();
                    assert!(
                        (reduction - f64::from(target_db)).abs() <= f64::from(tolerance_db),
                        "{}: reduction {reduction}",
                        case.name
                    );
                }
            }
            Check::TimeConstant {
                first_frame,
                crossing_db,
                rising,
                expected_frames,
                fraction_tolerance,
            } => {
                let elapsed = (first_frame..case.frames)
                    .position(|n| {
                        let reduction = -20.0
                            * (f64::from(output[(n - case.expected_first_frame) as usize])
                                / f64::from(input[n as usize]))
                            .abs()
                            .log10();
                        if rising {
                            reduction >= f64::from(crossing_db)
                        } else {
                            reduction <= f64::from(crossing_db)
                        }
                    })
                    .map(|n| u32::try_from(n + 1).expect("bounded crossing count"))
                    .expect("declared crossing occurs");
                let tolerance =
                    (f64::from(expected_frames) * f64::from(fraction_tolerance)).max(1.0);
                assert!(
                    f64::from(elapsed.abs_diff(expected_frames)) <= tolerance,
                    "{}: crossing {elapsed} vs {expected_frames}",
                    case.name
                );
            }
            Check::PeakFrame { channel: 0, frame } => {
                let peak = output
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
                    .expect("nonempty impulse")
                    .0;
                assert_eq!(
                    u32::try_from(peak).expect("bounded peak index") + case.expected_first_frame,
                    frame,
                    "{}",
                    case.name
                );
            }
            _ => {}
        }
    }

    /// The committed bytes come from `x86_64` Linux. Kernels call the
    /// platform maths library, so other platforms differ in the last bits
    /// (`vector-format.md`).
    #[test]
    #[cfg_attr(
        not(all(target_os = "linux", target_arch = "x86_64")),
        ignore = "the committed bytes are exact only on x86_64 Linux"
    )]
    fn committed_vectors_match_the_kernels() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/vectors");
        check(&directory).expect("reference vectors changed: run lambda-vectors generate");
    }

    #[test]
    fn generated_files_pass_check_and_edits_or_extra_files_fail() {
        let directory = TempDirectory::new();
        let files = generate(&directory.0).expect("generate reference files");
        check(&directory.0).expect("fresh vectors pass CI check");
        let extra = directory.0.join("stale.cbor");
        fs::write(&extra, b"stale").expect("write stale file");
        assert!(matches!(check(&directory.0), Err(Error::Difference(path)) if path == extra));
        fs::remove_file(extra).expect("remove stale fixture");
        let first = &files[0];
        let changed = directory.0.join(&first.name);
        let mut bytes = first.bytes.clone();
        bytes[0] ^= 1;
        fs::write(&changed, bytes).expect("change vector");
        assert!(matches!(check(&directory.0), Err(Error::Difference(path)) if path == changed));
        fs::remove_file(&changed).expect("remove changed fixture");
        assert!(matches!(check(&directory.0), Err(Error::Io { path, .. }) if path == changed));
    }

    #[test]
    fn independent_renders_are_byte_identical_and_small() {
        let first = render().expect("first render");
        let second = render().expect("second render");
        assert_eq!(first, second);
        assert_eq!(first.len(), lambda_dsp::FxKind::KERNELS.len() + 7);
        let size: usize = first.iter().map(|file| file.bytes.len()).sum();
        // About 300 kB per kind keeps the set reviewable.
        assert!(size <= 12_000_000, "reference set is {size} bytes");
    }

    #[test]
    fn cbor_records_preserve_samples_and_cover_rates_and_widths() {
        let samples = [
            0.0_f32,
            -0.0,
            1.0,
            -1.0,
            f32::MIN_POSITIVE,
            f32::from_bits(1),
        ];
        let packed = data::Plane::pack(&samples).expect("pack binary32 corner cases");
        let restored = unpack(&packed);
        assert_eq!(
            samples.map(f32::to_bits).as_slice(),
            restored
                .iter()
                .map(|sample| sample.to_bits())
                .collect::<Vec<_>>()
        );
        for file in render().expect("render files").into_iter().filter(|file| {
            Path::new(&file.name)
                .extension()
                .is_some_and(|extension| extension == "cbor")
        }) {
            let mut decoder = minicbor::Decoder::new(&file.bytes);
            let bundle: Bundle = decoder.decode().expect("decode complete CBOR map");
            assert_eq!(decoder.position(), file.bytes.len());
            assert_eq!(bundle.version, 1);
            // The generator has no input: its cases have width 0.
            // The bus format file: mono gain cases and N-channel folds.
            // The automix file: the sides of every member of a group.
            let widths: &[u8] = if bundle.kind == generator::KIND {
                &[0]
            } else if bundle.kind == surround::KIND {
                &[1, 3, 6, 8, 10, 12]
            } else if bundle.kind == automix::KIND {
                // One to three members: the planes of every member.
                &[1, 2, 3]
            } else {
                &[1, 2]
            };
            for rate in lambda_dsp::SampleRate::ALL {
                for &width in widths {
                    assert!(
                        bundle
                            .cases
                            .iter()
                            .any(|case| case.rate_hz == rate.hz() && case.input_width == width),
                        "{} lacks rate/width coverage",
                        file.name
                    );
                }
            }
            let mut identities = std::collections::HashSet::new();
            for case in bundle.cases {
                assert!(
                    identities.insert((case.name.clone(), case.rate_hz, case.input_width)),
                    "duplicate case {}",
                    case.name
                );
                assert_eq!(case.input.len(), usize::from(case.input_width));
                assert_eq!(case.expected.len(), usize::from(case.output_width));
                assert_eq!(case.blocks.iter().sum::<u32>(), case.frames);
                assert!(case.blocks.iter().all(|&count| (1..=1024).contains(&count)));
                assert!(
                    case.events
                        .windows(2)
                        .all(|pair| pair[0].frame <= pair[1].frame)
                );
                assert!(case.events.iter().all(|event| event.frame < case.frames));
                assert!(
                    case.reductions_db.is_empty() || case.reductions_db.len() == case.blocks.len()
                );
                assert!(case.expected_first_frame < case.frames);
                for plane in &case.expected {
                    assert_eq!(plane.samples, case.frames - case.expected_first_frame);
                }
                for plane in case.input.iter().chain(&case.destination) {
                    assert_eq!(plane.samples, case.frames);
                }
                for reference in case
                    .input
                    .iter()
                    .chain(&case.expected)
                    .chain(&case.destination)
                {
                    assert!(reference.zlib_f32_le.is_empty());
                    let index = reference
                        .reference
                        .expect("case planes reference the audio table");
                    let plane = &bundle.audio[index as usize];
                    assert!(plane.reference.is_none());
                    assert_eq!(reference.samples, plane.samples);
                    let samples = unpack(plane);
                    assert!(samples.iter().all(|sample| sample.is_finite()));
                    assert_eq!(
                        data::Plane::pack(&samples)
                            .expect("repack audio")
                            .zlib_f32_le,
                        plane.zlib_f32_le
                    );
                }
            }
        }
    }
}
