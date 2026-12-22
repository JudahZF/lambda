//! WAV files: the header that the recorder writes and updates, the header
//! that the player and the folder listing read, and the sample codecs.
//!
//! The recorder writes a header of fixed length: `RIFF`, a 28-byte `JUNK`
//! chunk, `fmt ` and `data`. It writes it again with the sizes once a
//! second, so a file that loses power reads to its last update. When the
//! file passes 4 GiB, the header becomes RF64 (EBU Tech 3306): `RIFF`
//! becomes `RF64` and `JUNK` becomes `ds64` with the 64-bit sizes. Files of
//! more than two tracks use `WAVE_FORMAT_EXTENSIBLE`. At its end a take
//! has a `lost` chunk with the frames that the disk did not keep up with.
//!
//! The reader takes any bytes: it reads only fixed fields, checks each
//! chunk against the file length, and skips other chunks by a seek.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use lambda_protocol::SampleFormat;

use crate::audio::to_24_bit;

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xFFFE;
/// The size of the `JUNK` chunk that becomes `ds64`.
const DS64: u32 = 28;
/// A size field of an RF64 file whose size is in `ds64`.
const IN_DS64: u32 = u32::MAX;
/// The `lost` chunk at the end of a take: its header and a `u64`.
const LOST: u64 = 16;

/// The format of the audio in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// The track count.
    pub tracks: u16,
    /// The sample rate in Hz.
    pub rate: u32,
    /// The sample format.
    pub sample: SampleFormat,
}

impl Format {
    /// The bytes of one frame: one sample of each track.
    pub fn frame_bytes(self) -> u64 {
        u64::from(self.tracks) * u64::from(self.sample.bytes())
    }
}

/// What a file's header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The audio format.
    pub format: Format,
    /// The byte offset of the first sample.
    pub data_offset: u64,
    /// The frames of audio, at most what the file holds.
    pub frames: u64,
    /// The frames that its recording lost, from its `lost` chunk.
    pub lost: u64,
}

/// A file that is not a WAV file that the player reads.
#[derive(Debug, thiserror::Error)]
pub enum WavError {
    /// The file did not read.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The file is not a RIFF WAVE or RF64 file.
    #[error("it is not a WAV file")]
    NotWav,
    /// The samples are in a format that the player does not read.
    #[error("its samples are {0}; the player reads 16, 24 or 32-bit integer and 32-bit float")]
    Unsupported(String),
}

/// The header for `data_bytes` of audio in `format`, and `trailer` bytes
/// of chunks after the audio.
fn header(format: Format, data_bytes: u64, trailer: u64) -> Vec<u8> {
    let extensible = format.tracks > 2;
    let fmt_len: u32 = if extensible { 40 } else { 16 };
    let tag = match format.sample {
        SampleFormat::Float32 => FLOAT,
        _ => PCM,
    };
    let length = 12 + 8 + DS64 + 8 + fmt_len + 8;
    // A file of odd length ends with a pad byte.
    let riff = u64::from(length) - 8 + data_bytes + (data_bytes & 1) + trailer;
    let large = riff > u64::from(u32::MAX);
    let mut out = Vec::with_capacity(length as usize);
    let small = |size: u64| u32::try_from(size).unwrap_or(IN_DS64);
    out.extend_from_slice(if large { b"RF64" } else { b"RIFF" });
    out.extend_from_slice(&small(riff).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    if large {
        out.extend_from_slice(b"ds64");
        out.extend_from_slice(&DS64.to_le_bytes());
        out.extend_from_slice(&riff.to_le_bytes());
        out.extend_from_slice(&data_bytes.to_le_bytes());
        out.extend_from_slice(&(data_bytes / format.frame_bytes()).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
    } else {
        out.extend_from_slice(b"JUNK");
        out.extend_from_slice(&DS64.to_le_bytes());
        out.extend_from_slice(&[0; DS64 as usize]);
    }
    let bits = format.sample.bytes() * 8;
    let align = format.tracks * format.sample.bytes();
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&fmt_len.to_le_bytes());
    out.extend_from_slice(&(if extensible { EXTENSIBLE } else { tag }).to_le_bytes());
    out.extend_from_slice(&format.tracks.to_le_bytes());
    out.extend_from_slice(&format.rate.to_le_bytes());
    out.extend_from_slice(&(format.rate * u32::from(align)).to_le_bytes());
    out.extend_from_slice(&align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    if extensible {
        out.extend_from_slice(&22_u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        // No speaker positions: the tracks are not a speaker layout.
        out.extend_from_slice(&0_u32.to_le_bytes());
        // The KSDATAFORMAT_SUBTYPE GUID of the tag.
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&[
            0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
        ]);
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&small(data_bytes).to_le_bytes());
    out
}

/// A WAV file that the recorder writes.
pub struct Writer {
    file: File,
    format: Format,
    data_bytes: u64,
    trailer: u64,
}

impl Writer {
    /// Writes the header of an empty file in `format` to `file`.
    ///
    /// # Errors
    ///
    /// The write failed.
    pub fn new(mut file: File, format: Format) -> io::Result<Self> {
        file.write_all(&header(format, 0, 0))?;
        Ok(Self {
            file,
            format,
            data_bytes: 0,
            trailer: 0,
        })
    }

    /// Adds encoded samples, whole frames.
    ///
    /// # Errors
    ///
    /// The write failed.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        self.data_bytes += bytes.len() as u64;
        Ok(())
    }

    /// Writes the header with the sizes of the samples so far, and makes
    /// the file durable up to them.
    ///
    /// # Errors
    ///
    /// The write failed.
    pub fn update(&mut self) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        let header = header(self.format, self.data_bytes, self.trailer);
        self.file.write_all(&header)?;
        self.file.seek(SeekFrom::End(0))?;
        self.file.sync_data()
    }

    /// Ends the file: the pad byte of an odd length, a `lost` chunk with
    /// `lost` frames when it lost any, then [`Self::update`].
    ///
    /// # Errors
    ///
    /// The write failed.
    pub fn finish(mut self, lost: u64) -> io::Result<()> {
        if self.data_bytes & 1 == 1 {
            self.file.write_all(&[0])?;
        }
        if lost > 0 {
            self.file.write_all(b"lost")?;
            self.file.write_all(&8_u32.to_le_bytes())?;
            self.file.write_all(&lost.to_le_bytes())?;
            self.trailer = LOST;
        }
        self.update()
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut word = [0; 8];
    word.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(word)
}

/// Reads the first `N` bytes of a chunk body of `size` bytes at `at`, or
/// `None` if the body is shorter or passes the end of the file.
fn body<const N: usize>(
    file: &mut (impl Read + Seek),
    at: u64,
    size: u32,
    length: u64,
) -> Result<Option<[u8; N]>, WavError> {
    if u64::from(size) < N as u64 || at + u64::from(size) > length {
        return Ok(None);
    }
    let mut bytes = [0; N];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

/// Reads the header of a WAV or RF64 file. The reader takes any bytes: it
/// reads fixed fields only, checks each chunk against the file length, and
/// skips other chunks by a seek, so a hostile file costs no memory and
/// ends. The data size is cut to what the file holds: a recording that
/// lost power has less than it says. A `lost` chunk after the audio gives
/// the frames that its recording lost.
///
/// # Errors
///
/// The file did not read, is not a WAV file, or has a format that the
/// player does not read.
pub fn read_header(file: &mut (impl Read + Seek)) -> Result<Header, WavError> {
    let length = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut riff = [0; 12];
    file.read_exact(&mut riff).map_err(|_| WavError::NotWav)?;
    if !matches!(&riff[..4], b"RIFF" | b"RF64") || &riff[8..] != b"WAVE" {
        return Err(WavError::NotWav);
    }
    let mut ds64_data = None;
    let mut format = None;
    let mut data = None;
    let mut lost = 0;
    // Each chunk moves `at` on by 8 bytes or more, so the scan ends.
    let mut at: u64 = 12;
    while at + 8 <= length {
        let mut chunk = [0; 8];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut chunk)?;
        let size = u32_at(&chunk, 4);
        let start = at + 8;
        match &chunk[..4] {
            b"ds64" => {
                let fields: [u8; 16] = body(file, start, size, length)?.ok_or(WavError::NotWav)?;
                ds64_data = Some(u64_at(&fields, 8));
            }
            b"fmt " => {
                let fields: [u8; 16] = body(file, start, size, length)?.ok_or(WavError::NotWav)?;
                let extensible: Option<[u8; 40]> = body(file, start, size, length)?;
                format = Some(fmt(&fields, extensible.as_ref())?);
            }
            b"data" => {
                let said = match (size, ds64_data) {
                    (IN_DS64, Some(bytes)) => bytes,
                    _ => u64::from(size),
                };
                let held = said.min(length - start);
                data = Some((start, held));
                // A take's `lost` chunk follows its audio.
                let Some(next) = start.checked_add(held + (held & 1)) else {
                    break;
                };
                at = next;
                continue;
            }
            b"lost" => {
                if let Some(fields) = body::<8>(file, start, size, length)? {
                    lost = u64_at(&fields, 0);
                }
            }
            _ => {}
        }
        at = start + u64::from(size) + u64::from(size & 1);
    }
    let format = format.ok_or(WavError::NotWav)?;
    let (data_offset, bytes) = data.ok_or(WavError::NotWav)?;
    Ok(Header {
        format,
        data_offset,
        frames: bytes / format.frame_bytes(),
        lost,
    })
}

/// The format of the fields of a `fmt ` chunk, with its extensible part
/// when it has one.
fn fmt(fields: &[u8; 16], extensible: Option<&[u8; 40]>) -> Result<Format, WavError> {
    let mut tag = u16_at(fields, 0);
    let tracks = u16_at(fields, 2);
    let rate = u32_at(fields, 4);
    let bits = u16_at(fields, 14);
    if tag == EXTENSIBLE
        && let Some(extensible) = extensible
    {
        tag = u16_at(extensible, 24);
    }
    let sample = match (tag, bits) {
        (PCM, 16) => SampleFormat::Int16,
        (PCM, 24) => SampleFormat::Int24,
        (PCM, 32) => SampleFormat::Int32,
        (FLOAT, 32) => SampleFormat::Float32,
        (FLOAT, bits) => return Err(WavError::Unsupported(format!("{bits}-bit float"))),
        (PCM, bits) => return Err(WavError::Unsupported(format!("{bits}-bit integer"))),
        (tag, _) => return Err(WavError::Unsupported(format!("format {tag:#06x}"))),
    };
    if tracks == 0 || rate == 0 {
        return Err(WavError::NotWav);
    }
    Ok(Format {
        tracks,
        rate,
        sample,
    })
}

/// Full scale of a 24-bit sample: 2^23. The encoding and the decoding use
/// the same scale, so a sample on the 24-bit grid comes back exactly.
const FULL_24: f32 = 8_388_608.0;

/// Samples that [`encode`] converts at once.
const ENCODE: usize = 64;

/// Appends `samples` to `out`: 32-bit float, or else 24-bit integer, where
/// samples past full scale clip.
pub fn encode(format: SampleFormat, samples: &[f32], out: &mut Vec<u8>) {
    let start = out.len();
    if format == SampleFormat::Float32 {
        out.resize(start + samples.len() * 4, 0);
        for (sample, bytes) in samples.iter().zip(out[start..].chunks_exact_mut(4)) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        return;
    }
    out.resize(start + samples.len() * 3, 0);
    let mut values = [0; ENCODE];
    for (samples, bytes) in samples
        .chunks(ENCODE)
        .zip(out[start..].chunks_mut(ENCODE * 3))
    {
        to_24_bit(samples, &mut values);
        for (value, bytes) in values.iter().zip(bytes.chunks_exact_mut(3)) {
            bytes.copy_from_slice(&value.to_le_bytes()[..3]);
        }
    }
}

/// Decodes `bytes` of `format` into `out`, one sample per item, as many as
/// both hold. A float that is not finite becomes 0: a NaN or an infinity
/// would latch the engine's filters.
#[allow(clippy::cast_precision_loss, reason = "audio samples")]
pub fn decode(format: SampleFormat, bytes: &[u8], out: &mut [f32]) {
    let samples = bytes.chunks_exact(usize::from(format.bytes()));
    for (sample, bytes) in out.iter_mut().zip(samples) {
        *sample = match format {
            SampleFormat::Int16 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
            SampleFormat::Int24 => {
                (i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8) as f32 / FULL_24
            }
            SampleFormat::Int32 => {
                i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
                    / 2_147_483_648.0
            }
            SampleFormat::Float32 => {
                let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                if value.is_finite() { value } else { 0.0 }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file past 4 GiB keeps its true size in `ds64`, and the header
    /// keeps its length, so the recorder rewrites it in place.
    #[test]
    fn a_large_file_becomes_rf64_in_place() {
        let format = Format {
            tracks: 64,
            rate: 48_000,
            sample: SampleFormat::Int24,
        };
        let bytes = 5 * 1024 * 1024 * 1024 + 192;
        let large = header(format, bytes, 0);
        assert_eq!(large.len(), header(format, 0, 0).len());
        assert_eq!(&large[..4], b"RF64");
        assert_eq!(large[28..36], bytes.to_le_bytes());
        let read = read_header(&mut io::Cursor::new(large)).unwrap();
        assert_eq!(read.format, format);
    }

    /// Review finding C1: a declared size made the reader allocate up to
    /// 4 GiB, and a size could send it past the file. Hostile headers now
    /// end in an error or in a cut size, with no large allocation.
    #[test]
    fn hostile_headers_cost_no_memory_and_end() {
        let format = Format {
            tracks: 2,
            rate: 48_000,
            sample: SampleFormat::Int16,
        };
        let good = header(format, 0, 0);
        let chunk = |id: &[u8; 4], size: u32| [&id[..], &size.to_le_bytes()].concat();
        let riff = [&b"RIFF"[..], &[0; 4], b"WAVE"].concat();
        let cases = [
            // A `fmt ` chunk that says it has nearly 4 GiB.
            [&riff[..], &chunk(b"fmt ", u32::MAX - 1), &[0; 16]].concat(),
            // A `ds64` chunk that says it has 4 GiB.
            [&riff[..], &chunk(b"ds64", u32::MAX), &[0; 28]].concat(),
            // An unknown chunk that runs past the end, so no `data` comes.
            [&riff[..], &chunk(b"LIST", 0x7FFF_FFFF)].concat(),
        ];
        for case in cases {
            let read = assert_no_alloc::assert_no_alloc(|| {
                read_header(&mut io::Cursor::new(&case)).map(|header| header.frames)
            });
            assert!(read.is_err(), "{read:?}");
        }
        // A data size past the end is cut to what the file holds.
        let mut past = good.clone();
        let size = past.len() - 4;
        past[size..].copy_from_slice(&0xFFFF_FFF0_u32.to_le_bytes());
        past.extend_from_slice(&[0; 8]);
        let read = read_header(&mut io::Cursor::new(past)).unwrap();
        assert_eq!(read.frames, 2);
    }

    /// Review finding C6: a float file passed a NaN or an infinity to the
    /// engine. It plays 0 there.
    #[test]
    fn a_float_that_is_not_finite_plays_as_zero() {
        let bytes: Vec<u8> = [f32::NAN, f32::INFINITY, 0.5]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let mut out = [1.0; 3];
        decode(SampleFormat::Float32, &bytes, &mut out);
        assert_eq!(out.map(f32::to_bits), [0.0_f32, 0.0, 0.5].map(f32::to_bits));
    }

    /// Review finding C5: a finished take lost its count of lost frames.
    /// The count stays in the file's `lost` chunk after the audio.
    #[test]
    fn a_take_keeps_its_lost_frames() {
        let path = std::env::temp_dir().join(format!("lambda-lost-{}.wav", uuid::Uuid::now_v7()));
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Int24,
        };
        let mut writer = Writer::new(File::create(&path).unwrap(), format).unwrap();
        writer.write(&[0; 3]).unwrap();
        writer.finish(480).unwrap();
        let header = read_header(&mut File::open(&path).unwrap()).unwrap();
        assert_eq!((header.frames, header.lost), (1, 480));
        std::fs::remove_file(path).unwrap();
    }
}
