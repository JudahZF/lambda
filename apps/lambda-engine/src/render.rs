//! Streaming WAV render through the production offline engine.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read};
use std::path::Path;

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{OutputSource, Show, cbor};

use crate::Result;
use crate::cli::Render;

const BLOCK: BlockFrames = match BlockFrames::new(64) {
    Some(block) => block,
    None => panic!("64 is a valid block size"),
};

#[derive(Debug)]
pub(crate) struct Rendered {
    pub frames: u32,
    pub channels: u16,
    pub latency: u32,
}

pub(crate) fn render(args: &Render) -> Result<Rendered> {
    let show: Show = cbor::decode(
        &fs::read(&args.show)
            .map_err(|error| format!("cannot read show {}: {error}", args.show.display()))?,
    )
    .map_err(|error| format!("cannot read show document: {error}"))?;
    show.validate()
        .map_err(|error| format!("the show is not valid: {error}"))?;
    for source in [&args.show, &args.input] {
        if args.output.exists() && fs::canonicalize(source)? == fs::canonicalize(&args.output)? {
            return Err("the output must not replace the show or input file".into());
        }
    }
    let unreadable =
        |error: hound::Error| format!("cannot read input WAV {}: {error}", args.input.display());
    let file = File::open(&args.input).map_err(|error| unreadable(error.into()))?;
    let mut file = BufReader::new(file);
    let reader = WavReader::new(&mut file).map_err(unreadable)?;
    let (spec, samples, frames) = (reader.spec(), reader.len(), reader.duration());
    validate_wav(spec, samples, show.rate.hz())?;
    let source = Source::new(file, spec, samples)?;
    let outputs = output_channels(&show)?;
    let inputs = show
        .patch
        .inputs
        .iter()
        .try_fold(spec.channels, |count, patch| {
            let width = u16::try_from(show.channel(patch.channel)?.width.channels())?;
            let end = patch
                .input
                .0
                .checked_add(width)
                .ok_or("input patch exceeds the channel range")?;
            Ok::<_, Box<dyn std::error::Error>>(count.max(end))
        })?;
    let mut engine = Offline::new(
        show,
        OfflineConfig {
            fx: lambda_engine::FxKinds::default(),
            block: BLOCK,
            io: IoChannels { inputs, outputs },
            workers: args.workers,
        },
    )
    .map_err(|error| format!("cannot run the show offline: {error}"))?;
    let latency = engine.control().latency();
    let parent = args
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = WavWriter::new(
        // hound writes each sample on its own: without a buffer, that is one
        // system call per sample.
        BufWriter::new(temporary.as_file_mut()),
        WavSpec {
            channels: outputs,
            sample_rate: spec.sample_rate,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        },
    )?;
    let mut input = Planar::new(usize::from(inputs), BLOCK.frames());
    let mut output = Planar::new(usize::from(outputs), BLOCK.frames());
    process(
        &mut engine,
        &mut input,
        &mut output,
        &mut writer,
        source,
        frames,
    )?;
    writer.finalize()?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&args.output)
        .map_err(|error| format!("cannot write output {}: {error}", args.output.display()))?;
    Ok(Rendered {
        frames,
        channels: outputs,
        latency,
    })
}

/// Decodes little-endian samples of one format; full scale is 1.0.
type Decode = fn(&[u8], &mut [f32]);

/// The input samples from the end of the WAV header, read and decoded one
/// block at a time. hound decodes each sample on its own, at several times
/// the cost of the engine's own block copies.
struct Source {
    file: BufReader<File>,
    channels: usize,
    /// The bytes of one sample.
    width: usize,
    decode: Decode,
    bytes: Vec<u8>,
    samples: Vec<f32>,
}

impl Source {
    /// The `samples` samples of `spec` in `file`, which is at the first one,
    /// as hound leaves it.
    fn new(mut file: BufReader<File>, spec: WavSpec, samples: u32) -> Result<Self> {
        // hound does not say how many bytes hold a sample. The length of the
        // data chunk, just before the first sample, does.
        let mut length = [0; 4];
        file.seek_relative(-4)?;
        file.read_exact(&mut length)?;
        let width = u32::from_le_bytes(length)
            .checked_div(samples)
            .unwrap_or(u32::from(spec.bits_per_sample.div_ceil(8)));
        let decode: Decode = match (spec.sample_format, spec.bits_per_sample, width) {
            (SampleFormat::Float, 32, 4) => |bytes, out| decode(bytes, out, f32::from_le_bytes),
            // 8-bit WAV samples are unsigned.
            (SampleFormat::Int, 8, 1) => {
                |bytes, out| decode(bytes, out, |[a]| from_int([0, 0, 0, a ^ 0x80]))
            }
            (SampleFormat::Int, 16, 2) => {
                |bytes, out| decode(bytes, out, |[a, b]| from_int([0, 0, a, b]))
            }
            (SampleFormat::Int, 24, 3) => {
                |bytes, out| decode(bytes, out, |[a, b, c]| from_int([0, a, b, c]))
            }
            (SampleFormat::Int, 24, 4) => {
                |bytes, out| decode(bytes, out, |[a, b, c, _]| from_int([0, a, b, c]))
            }
            (SampleFormat::Int, 32, 4) => |bytes, out| decode(bytes, out, from_int),
            _ => return Err(UNSUPPORTED.into()),
        };
        Ok(Self {
            file,
            channels: usize::from(spec.channels),
            width: usize::try_from(width)?,
            decode,
            bytes: Vec::new(),
            samples: Vec::new(),
        })
    }

    /// Reads the next `frames` frames into the first channels of `input`,
    /// from their first frame.
    fn read(&mut self, input: &mut Planar, frames: usize) -> Result<()> {
        let count = frames * self.channels;
        self.bytes.resize(count * self.width, 0);
        self.samples.resize(count, 0.0);
        self.file
            .read_exact(&mut self.bytes)
            .map_err(|error| format!("the WAV ends before its declared length: {error}"))?;
        (self.decode)(&self.bytes, &mut self.samples);
        if !self.samples.iter().all(|sample| sample.is_finite()) {
            return Err("the input WAV contains a non-finite sample".into());
        }
        for (channel, plane) in input.iter_mut().take(self.channels).enumerate() {
            for (to, frame) in plane
                .iter_mut()
                .zip(self.samples.chunks_exact(self.channels))
            {
                *to = frame[channel];
            }
        }
        Ok(())
    }
}

fn decode<const N: usize>(bytes: &[u8], out: &mut [f32], sample: impl Fn([u8; N]) -> f32) {
    for (out, bytes) in out.iter_mut().zip(bytes.as_chunks().0) {
        *out = sample(*bytes);
    }
}

/// A sample in the high bytes of an `i32`, so that full scale is 2^31 for
/// every width.
#[allow(
    clippy::cast_precision_loss,
    reason = "WAV integer samples are normalized to f32 audio"
)]
fn from_int(bytes: [u8; 4]) -> f32 {
    i32::from_le_bytes(bytes) as f32 / 2_147_483_648.0
}

const UNSUPPORTED: &str = "use a 32-bit float or 8/16/24/32-bit integer WAV";

fn validate_wav(spec: WavSpec, samples: u32, rate: u32) -> Result<()> {
    if spec.sample_rate != rate {
        return Err(format!(
            "input WAV is {} Hz, but the show is {} Hz; resampling is not supported",
            spec.sample_rate, rate
        )
        .into());
    }
    if spec.channels == 0 || !samples.is_multiple_of(u32::from(spec.channels)) {
        return Err("the WAV has an incomplete audio frame".into());
    }
    match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) | (SampleFormat::Int, 8 | 16 | 24 | 32) => {}
        _ => return Err(UNSUPPORTED.into()),
    }
    Ok(())
}

fn output_channels(show: &Show) -> Result<u16> {
    let count = show.patch.outputs.iter().try_fold(0, |count, patch| {
        let width = match patch.source {
            OutputSource::Bus(id) => u16::try_from(show.bus(id)?.format.channels())?,
            OutputSource::Cue(_) => 2,
            OutputSource::Tie(_) => 1,
            OutputSource::Direct { channel, .. } => {
                u16::try_from(show.channel(channel)?.width.channels())?
            }
        };
        let end = patch
            .output
            .0
            .checked_add(width)
            .ok_or("output patch exceeds the channel range")?;
        Ok::<_, Box<dyn std::error::Error>>(count.max(end))
    })?;
    if count == 0 {
        return Err("the show has no patched outputs".into());
    }
    Ok(count)
}

fn process<W: std::io::Write + std::io::Seek>(
    engine: &mut Offline,
    input: &mut Planar,
    output: &mut Planar,
    writer: &mut WavWriter<W>,
    mut source: Source,
    frames: u32,
) -> Result<()> {
    let mut remaining = usize::try_from(frames)?;
    while remaining != 0 {
        let count = remaining.min(BLOCK.frames());
        input.fill(0.0);
        source.read(input, count)?;
        let inputs: Vec<_> = input.iter().collect();
        let mut outputs: Vec<_> = output.iter_mut().collect();
        engine.render_block(&inputs, &mut outputs);
        for frame in 0..count {
            for channel in output.iter() {
                writer.write_sample(channel[frame])?;
            }
        }
        remaining -= count;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_model::{
        Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, InputPatch,
        IoChannel, OutputPatch, SampleRate, ShowId, SourceSide, Tap, Width,
    };
    use std::num::NonZeroU16;

    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "Render",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Mono,
            BusProfile::In32,
        );
        let mut channel = Channel::new(ChannelId::generate(), "In", Width::Mono);
        channel.sends.push(BusSend::new(bus.id, Tap::PreFader));
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(bus.id),
            output: IoChannel(0),
            group: None,
        });
        show.channels.push(channel);
        show.buses.push(bus);
        show
    }

    #[test]
    fn wav_render_keeps_exact_samples_latency_and_partial_block_for_all_workers() {
        let directory = tempfile::tempdir().unwrap();
        let show_path = directory.path().join("test.show");
        fs::write(&show_path, cbor::encode(&show())).unwrap();
        let input = directory.path().join("in.wav");
        let mut writer = WavWriter::create(
            &input,
            WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            },
        )
        .unwrap();
        for frame in 0..199 {
            writer
                .write_sample(if frame == 17 { 8192_i16 } else { 0 })
                .unwrap();
        }
        writer.finalize().unwrap();
        for workers in [1, 2, 8] {
            let output = directory.path().join(format!("out-{workers}.wav"));
            let rendered = render(&Render {
                show: show_path.clone(),
                input: input.clone(),
                output: output.clone(),
                workers: NonZeroU16::new(workers).unwrap(),
            })
            .unwrap();
            assert_eq!(
                (rendered.frames, rendered.channels, rendered.latency),
                (199, 1, 64)
            );
            let mut reader = WavReader::open(output).unwrap();
            assert_eq!(reader.spec().sample_format, SampleFormat::Float);
            let samples: Vec<_> = reader
                .samples::<f32>()
                .collect::<hound::Result<_>>()
                .unwrap();
            assert_eq!(samples.len(), 199);
            for (frame, sample) in samples.iter().enumerate() {
                assert_eq!(
                    sample.to_bits(),
                    (if frame == 81 { 0.25_f32 } else { 0.0 }).to_bits(),
                    "frame {frame}, workers {workers}"
                );
            }
        }
    }

    /// The block decoder gives the value of hound's sample iterator, scaled,
    /// for each format that `render` reads, 24 bits in 4 bytes too.
    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "the scale of the samples")]
    fn every_integer_format_decodes_as_hound_does() {
        let directory = tempfile::tempdir().unwrap();
        for (bits, width) in [(8_u16, 1_u16), (16, 2), (24, 3), (24, 4), (32, 4)] {
            let path = directory.path().join(format!("{bits}-{width}.wav"));
            let (channels, frames) = (3, 70);
            let samples = channels * frames;
            // Every byte value, so both signs and both limits of each byte.
            let data: Vec<u8> = (0..samples * width).map(|k| (k * 37 % 256) as u8).collect();
            let mut file = b"RIFF\0\0\0\0WAVEfmt \x28\0\0\0\xFE\xFF".to_vec();
            file.extend(channels.to_le_bytes());
            file.extend(48_000_u32.to_le_bytes());
            file.extend((48_000 * u32::from(channels * width)).to_le_bytes());
            for field in [channels * width, width * 8, 22, bits, 0, 0] {
                file.extend(field.to_le_bytes());
            }
            // KSDATAFORMAT_SUBTYPE_PCM
            file.extend(b"\x01\0\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71data");
            file.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
            file.extend(data);
            fs::write(&path, file).unwrap();

            let scale = 2.0_f64.powi(i32::from(bits) - 1);
            let mut reader = WavReader::open(&path).unwrap();
            let expected: Vec<u32> = (reader.samples::<i32>())
                .map(|sample| ((f64::from(sample.unwrap()) / scale) as f32).to_bits())
                .collect();
            let mut file = BufReader::new(File::open(&path).unwrap());
            let spec = WavReader::new(&mut file).unwrap().spec();
            let mut source = Source::new(file, spec, u32::from(samples)).unwrap();
            let mut input = Planar::new(3, usize::from(frames));
            source.read(&mut input, usize::from(frames)).unwrap();
            for (channel, plane) in input.iter().enumerate() {
                for (frame, sample) in plane.iter().enumerate() {
                    assert_eq!(
                        sample.to_bits(),
                        expected[frame * 3 + channel],
                        "{bits} bits in {width} bytes, channel {channel}, frame {frame}"
                    );
                }
            }
            assert!(source.read(&mut input, 1).is_err(), "the WAV has ended");
        }
    }

    #[test]
    fn format_errors_do_not_replace_existing_output() {
        let directory = tempfile::tempdir().unwrap();
        let show_path = directory.path().join("test.show");
        fs::write(&show_path, cbor::encode(&show())).unwrap();
        let input = directory.path().join("in.wav");
        WavWriter::create(
            &input,
            WavSpec {
                channels: 1,
                sample_rate: 96_000,
                bits_per_sample: 32,
                sample_format: SampleFormat::Float,
            },
        )
        .unwrap()
        .finalize()
        .unwrap();
        let output = directory.path().join("keep.wav");
        fs::write(&output, b"keep").unwrap();
        let mut args = Render {
            show: show_path,
            input,
            output: output.clone(),
            workers: NonZeroU16::MIN,
        };
        assert!(
            render(&args)
                .unwrap_err()
                .to_string()
                .contains("resampling")
        );
        assert_eq!(fs::read(output).unwrap(), b"keep");
        args.output = args.input.clone();
        assert!(
            render(&args)
                .unwrap_err()
                .to_string()
                .contains("must not replace")
        );
    }

    #[test]
    fn float_stereo_wav_keeps_interleaving_and_unpatched_outputs_silent() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = show();
        show.channels[0].width = Width::Stereo;
        show.buses[0].format = lambda_model::BusFormat::Stereo;
        show.patch.outputs[0].output = IoChannel(2);
        let show_path = directory.path().join("stereo.show");
        fs::write(&show_path, cbor::encode(&show)).unwrap();
        let input = directory.path().join("stereo.wav");
        let mut writer = WavWriter::create(
            &input,
            WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: SampleFormat::Float,
            },
        )
        .unwrap();
        for frame in 0..131 {
            writer
                .write_sample(if frame == 7 { 0.5_f32 } else { 0.0 })
                .unwrap();
            writer
                .write_sample(if frame == 8 { -0.25_f32 } else { 0.0 })
                .unwrap();
        }
        writer.finalize().unwrap();
        let output = directory.path().join("out.wav");
        let result = render(&Render {
            show: show_path,
            input,
            output: output.clone(),
            workers: NonZeroU16::MIN,
        })
        .unwrap();
        assert_eq!((result.channels, result.frames), (4, 131));
        let samples = WavReader::open(output)
            .unwrap()
            .into_samples::<f32>()
            .collect::<hound::Result<Vec<_>>>()
            .unwrap();
        for (frame, channels) in samples.chunks_exact(4).enumerate() {
            let expected = [
                0.0_f32,
                0.0,
                if frame == 71 { 0.5 } else { 0.0 },
                if frame == 72 { -0.25 } else { 0.0 },
            ];
            assert_eq!(
                channels
                    .iter()
                    .map(|sample| sample.to_bits())
                    .collect::<Vec<_>>(),
                expected.map(f32::to_bits)
            );
        }
    }

    #[test]
    fn direct_outputs_use_channel_width_for_wav_sizing() {
        let mut show = show();
        show.patch.outputs.clear();
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: show.channels[0].id,
                tap: lambda_model::DirectTap::PostFader,
            },
            output: IoChannel(3),
            group: None,
        });
        assert_eq!(output_channels(&show).unwrap(), 4);
        show.channels[0].width = Width::Stereo;
        assert_eq!(output_channels(&show).unwrap(), 5);
    }
}
