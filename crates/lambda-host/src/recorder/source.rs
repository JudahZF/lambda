//! The files that the player plays: WAV (RF64 too) and FLAC. [`probe`]
//! reads what the listing shows; [`Source`] decodes the samples on the
//! reader thread, as finite `f32` interleaved frames.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use lambda_protocol::{FileKind, SampleFormat};

use super::wav::{self, Format};

/// What the listing and the reader need of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// The kind of file.
    pub kind: FileKind,
    /// The audio format, at the file's own rate.
    pub format: Format,
    /// The length in frames, at the file's rate.
    pub frames: u64,
    /// The frames that its recording lost (WAV takes).
    pub lost: u64,
}

/// The kind of a file name, by its extension, if the player plays it.
pub fn kind(name: &str) -> Option<FileKind> {
    let extension = Path::new(name).extension()?;
    if extension.eq_ignore_ascii_case("wav") {
        Some(FileKind::Wav)
    } else if extension.eq_ignore_ascii_case("flac") {
        Some(FileKind::Flac)
    } else {
        None
    }
}

/// The sample format that names a FLAC file's bit depth.
fn flac_format(bits: u32) -> SampleFormat {
    match bits {
        0..=16 => SampleFormat::Int16,
        17..=24 => SampleFormat::Int24,
        _ => SampleFormat::Int32,
    }
}

/// Reads the facts of the file at `path`, a file of `kind`.
///
/// # Errors
///
/// The file did not read, or the player does not play it, in words.
pub fn probe(path: &Path, kind: FileKind) -> Result<Info, String> {
    match kind {
        FileKind::Wav => {
            let mut file = File::open(path).map_err(|error| error.to_string())?;
            let header = wav::read_header(&mut file).map_err(|error| error.to_string())?;
            Ok(Info {
                kind: FileKind::Wav,
                format: header.format,
                frames: header.frames,
                lost: header.lost,
            })
        }
        FileKind::Flac => {
            let reader = claxon::FlacReader::open(path).map_err(|error| error.to_string())?;
            let info = reader.streaminfo();
            let tracks = u16::try_from(info.channels).map_err(|_| "too many channels")?;
            if tracks == 0 || info.sample_rate == 0 {
                return Err("it has no audio".into());
            }
            Ok(Info {
                kind: FileKind::Flac,
                format: Format {
                    tracks,
                    rate: info.sample_rate,
                    sample: flac_format(info.bits_per_sample),
                },
                frames: info.samples.ok_or("it does not say its length")?,
                lost: 0,
            })
        }
    }
}

/// The samples of a file, from a frame.
pub enum Source {
    /// A WAV file at its data, and the frames left.
    Wav {
        file: BufReader<File>,
        format: Format,
        left: u64,
        bytes: Vec<u8>,
    },
    /// A FLAC file, its decoded frames that wait, and the scale of its
    /// integer samples.
    Flac {
        reader: Box<claxon::FlacReader<File>>,
        waiting: Vec<f32>,
        used: usize,
        block: Vec<i32>,
        scale: f32,
    },
}

impl Source {
    /// Opens the file at `path` of `info` at frame `start` of the file.
    ///
    /// # Errors
    ///
    /// The file did not read.
    /// The file may differ from the listing: the facts of the open file
    /// count. A shorter file starts at most at its end; another format is
    /// refused.
    pub fn open(path: &Path, info: &Info, start: u64) -> io::Result<Self> {
        let changed = || io::Error::other("the file changed since the listing");
        match info.kind {
            FileKind::Wav => {
                let mut file = File::open(path)?;
                let header = wav::read_header(&mut file).map_err(io::Error::other)?;
                if header.format != info.format {
                    return Err(changed());
                }
                let start = start.min(header.frames);
                let offset = (start.checked_mul(header.format.frame_bytes()))
                    .and_then(|bytes| bytes.checked_add(header.data_offset))
                    .ok_or_else(changed)?;
                file.seek(SeekFrom::Start(offset))?;
                Ok(Self::Wav {
                    file: BufReader::new(file),
                    format: header.format,
                    left: header.frames - start,
                    bytes: Vec::new(),
                })
            }
            FileKind::Flac => {
                let start = start.min(info.frames);
                let reader = claxon::FlacReader::open(path).map_err(io::Error::other)?;
                let stream = reader.streaminfo();
                if stream.sample_rate != info.format.rate
                    || stream.channels != u32::from(info.format.tracks)
                {
                    return Err(changed());
                }
                let bits = stream.bits_per_sample.clamp(1, 32);
                #[allow(clippy::cast_precision_loss, reason = "a power of two")]
                let scale = 1.0 / (1_u64 << (bits - 1)) as f32;
                let mut source = Self::Flac {
                    reader: Box::new(reader),
                    waiting: Vec::new(),
                    used: 0,
                    block: Vec::new(),
                    scale,
                };
                // FLAC has no seek here: decode up to the start.
                let tracks = usize::from(info.format.tracks);
                let mut skip = vec![0.0; 4096 * tracks];
                let mut left = start;
                while left > 0 {
                    let want = usize::try_from(left).map_or(4096, |left| left.min(4096));
                    let read = source.read(&mut skip[..want * tracks], tracks)?;
                    if read == 0 {
                        break;
                    }
                    left -= read as u64;
                }
                Ok(source)
            }
        }
    }

    /// Reads whole frames of `tracks` into `out`, finite samples only.
    /// Returns the frames read: 0 at the end of the file.
    ///
    /// # Errors
    ///
    /// The file did not read.
    pub fn read(&mut self, out: &mut [f32], tracks: usize) -> io::Result<usize> {
        match self {
            Self::Wav {
                file,
                format,
                left,
                bytes,
            } => {
                let frames = (out.len() / tracks).min(usize::try_from(*left).unwrap_or(usize::MAX));
                let frame_bytes = usize::try_from(format.frame_bytes()).unwrap_or(usize::MAX);
                // A file that became shorter while it plays ends there.
                bytes.clear();
                let want = frames.saturating_mul(frame_bytes) as u64;
                file.by_ref().take(want).read_to_end(bytes)?;
                let frames = bytes.len() / frame_bytes.max(1);
                if frames == 0 {
                    *left = 0;
                }
                wav::decode(format.sample, bytes, out);
                *left = left.saturating_sub(frames as u64);
                Ok(frames)
            }
            Self::Flac {
                reader,
                waiting,
                used,
                block,
                scale,
            } => {
                let mut filled = 0;
                while filled < out.len() {
                    if *used == waiting.len() {
                        let next = reader
                            .blocks()
                            .read_next_or_eof(std::mem::take(block))
                            .map_err(io::Error::other)?;
                        let Some(next) = next else {
                            break;
                        };
                        waiting.clear();
                        *used = 0;
                        let channels = next.channels().min(u32::try_from(tracks).unwrap_or(0));
                        for frame in 0..next.duration() {
                            for channel in 0..channels {
                                #[allow(clippy::cast_precision_loss, reason = "audio samples")]
                                waiting.push(next.sample(channel, frame) as f32 * *scale);
                            }
                        }
                        *block = next.into_buffer();
                    }
                    let take = (waiting.len() - *used).min(out.len() - filled);
                    out[filled..filled + take].copy_from_slice(&waiting[*used..*used + take]);
                    *used += take;
                    filled += take;
                }
                Ok(filled / tracks)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding R12: a file that became shorter since the listing
    /// made the start underflow. It opens at its new end and reads nothing.
    #[test]
    fn a_file_that_became_shorter_opens_at_its_end() {
        let path = std::env::temp_dir().join(format!("lambda-short-{}.wav", uuid::Uuid::now_v7()));
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: lambda_protocol::SampleFormat::Int16,
        };
        let mut writer = wav::Writer::new(File::create(&path).unwrap(), format).unwrap();
        writer.write(&[0; 200]).unwrap();
        writer.finish(0).unwrap();
        let info = probe(&path, FileKind::Wav).unwrap();
        assert_eq!(info.frames, 100);
        let length = std::fs::metadata(&path).unwrap().len();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(length - 180)
            .unwrap();
        let mut source = Source::open(&path, &info, 50).unwrap();
        let mut out = [0.0; 64];
        assert_eq!(source.read(&mut out, 1).unwrap(), 0);
        std::fs::remove_file(path).unwrap();
    }
}
