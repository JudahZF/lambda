//! The versioned CBOR records. Keys and enum codes are part of the file format.

use lambda_dsp::{ParamDesc, ParamId};
use minicbor::{Decode, Encode};

#[derive(Debug, Encode, Decode)]
#[cbor(map)]
pub(crate) struct Bundle {
    #[n(0)]
    pub version: u16,
    #[n(1)]
    pub kind: u16,
    #[n(2)]
    pub name: String,
    #[n(3)]
    pub spec: String,
    #[n(4)]
    pub cases: Vec<Case>,
    #[n(5)]
    pub audio: Vec<Plane>,
}

impl Bundle {
    pub fn deduplicate_audio(&mut self) -> Result<(), crate::Error> {
        let mut indices = std::collections::HashMap::new();
        for case in &mut self.cases {
            for plane in case
                .input
                .iter_mut()
                .chain(&mut case.expected)
                .chain(&mut case.destination)
            {
                let key = (plane.samples, std::mem::take(&mut plane.zlib_f32_le));
                let index = if let Some(&index) = indices.get(&key) {
                    index
                } else {
                    let index =
                        u32::try_from(self.audio.len()).map_err(|_| crate::Error::TooManyFrames)?;
                    self.audio.push(Plane {
                        samples: key.0,
                        zlib_f32_le: key.1.clone(),
                        reference: None,
                    });
                    indices.insert(key, index);
                    index
                };
                plane.reference = Some(index);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Encode, Decode)]
#[cbor(map)]
pub(crate) struct Case {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub rate_hz: u32,
    #[n(2)]
    pub input_width: u8,
    #[n(3)]
    pub output_width: u8,
    #[n(4)]
    pub frames: u32,
    #[n(5)]
    pub parameters: Vec<Parameter>,
    #[n(6)]
    pub events: Vec<Event>,
    #[n(7)]
    pub input: Vec<Plane>,
    #[n(8)]
    pub expected: Vec<Plane>,
    #[n(9)]
    pub checks: Vec<Check>,
    #[n(10)]
    pub stimulus: String,
    #[n(11)]
    pub seed: Option<u32>,
    #[n(12)]
    pub blocks: Vec<u32>,
    #[n(13)]
    pub reductions_db: Vec<f32>,
    #[n(14)]
    pub peaks: Vec<[f32; 2]>,
    #[n(15)]
    pub note: String,
    #[n(16)]
    pub latency_frames: u32,
    #[n(17)]
    pub destination: Vec<Plane>,
    #[n(18)]
    pub operation: Operation,
    #[n(19)]
    pub expected_first_frame: u32,
}

#[derive(Clone, Copy, Debug, Encode, Decode)]
#[cbor(index_only)]
pub(crate) enum Operation {
    #[n(0)]
    Fx,
    #[n(1)]
    Base,
    #[n(2)]
    Gain,
    #[n(3)]
    Polarity,
    #[n(4)]
    Alignment,
    #[n(5)]
    Mute,
    #[n(6)]
    Pan,
    #[n(7)]
    Send,
    #[n(8)]
    Sum,
    #[n(9)]
    Meter,
    #[n(10)]
    BusDelay,
    #[n(11)]
    StereoImage,
    #[n(12)]
    Generator,
    #[n(13)]
    ChannelDelay,
    #[n(14)]
    Panner,
    #[n(15)]
    Fold,
    #[n(16)]
    Automix,
    #[n(17)]
    PreampModel,
}

#[derive(Clone, Debug, Encode, Decode)]
#[cbor(map)]
pub(crate) struct Parameter {
    #[n(0)]
    pub id: u16,
    #[n(1)]
    pub key: String,
    #[n(2)]
    pub value: f32,
}

#[derive(Clone, Debug, Encode, Decode)]
#[cbor(map)]
pub(crate) struct Event {
    #[n(0)]
    pub frame: u32,
    #[n(1)]
    pub id: u16,
    #[n(2)]
    pub value: f32,
}

#[derive(Debug, Encode, Decode)]
#[cbor(map)]
pub(crate) struct Plane {
    #[n(0)]
    pub samples: u32,
    #[cbor(n(1), with = "minicbor::bytes")]
    pub zlib_f32_le: Vec<u8>,
    #[n(2)]
    pub reference: Option<u32>,
}

impl Plane {
    pub fn pack(samples: &[f32]) -> Result<Self, crate::Error> {
        let count = u32::try_from(samples.len()).map_err(|_| crate::Error::TooManyFrames)?;
        let mut bytes = vec![0; samples.len() * 4];
        let mut previous = 0_u32;
        for (index, sample) in samples.iter().enumerate() {
            let bits = sample.to_bits();
            let delta = (bits ^ previous).to_le_bytes();
            for (lane, byte) in delta.into_iter().enumerate() {
                bytes[lane * samples.len() + index] = byte;
            }
            previous = bits;
        }
        Ok(Self {
            samples: count,
            zlib_f32_le: miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 6),
            reference: None,
        })
    }
}

// minicbor encodes these as [variant_code, [fields in the order shown]].
#[derive(Debug, Encode, Decode)]
pub(crate) enum Check {
    #[n(0)]
    SampleError {
        #[n(0)]
        absolute: f32,
        #[n(1)]
        relative: f32,
    },
    #[n(1)]
    RmsError {
        #[n(0)]
        absolute: f32,
        #[n(1)]
        relative: f32,
    },
    #[n(2)]
    RelativeRmsError {
        #[n(0)]
        limit: f32,
    },
    #[n(3)]
    ResponseDb {
        #[n(0)]
        frequency_hz: f32,
        #[n(1)]
        first_frame: u32,
        #[n(2)]
        frames: u32,
        #[n(3)]
        tolerance_db: f32,
    },
    #[n(4)]
    ReductionDb {
        #[n(0)]
        first_frame: u32,
        #[n(1)]
        frames: u32,
        #[n(2)]
        target_db: f32,
        #[n(3)]
        tolerance_db: f32,
    },
    #[n(5)]
    TimeConstant {
        #[n(0)]
        first_frame: u32,
        #[n(1)]
        crossing_db: f32,
        #[n(2)]
        rising: bool,
        #[n(3)]
        expected_frames: u32,
        #[n(4)]
        fraction_tolerance: f32,
    },
    #[n(6)]
    PeakFrame {
        #[n(0)]
        channel: u8,
        #[n(1)]
        frame: u32,
    },
    #[n(7)]
    SilentChannel {
        #[n(0)]
        channel: u8,
    },
    #[n(8)]
    FinitePeak {
        #[n(0)]
        exclusive_limit: f32,
    },
    #[n(9)]
    MeterDb {
        #[n(0)]
        tolerance_db: f32,
    },
    #[n(10)]
    PeaksError {
        #[n(0)]
        absolute: f32,
    },
    #[n(11)]
    ExactSamples,
    #[n(12)]
    ScaledMaximumError {
        #[n(0)]
        scale: f32,
    },
    #[n(13)]
    ZeroReferenceError {
        #[n(0)]
        absolute: f32,
    },
}

pub(crate) fn parameters(descriptors: &[ParamDesc], changes: &[(u16, f32)]) -> Vec<Parameter> {
    descriptors
        .iter()
        .map(|desc| Parameter {
            id: desc.id.0,
            key: desc.key.to_owned(),
            value: changes
                .iter()
                .find_map(|&(id, value)| (id == desc.id.0).then_some(value))
                .unwrap_or(desc.default),
        })
        .collect()
}

pub(crate) fn validate_parameters(
    descriptors: &[ParamDesc],
    parameters: &[Parameter],
    events: &[Event],
) -> Result<(), crate::Error> {
    for (id, value) in parameters
        .iter()
        .map(|param| (param.id, param.value))
        .chain(events.iter().map(|event| (event.id, event.value)))
    {
        let Some(desc) = descriptors.iter().find(|desc| desc.id == ParamId(id)) else {
            return Err(crate::Error::InvalidParameter(id));
        };
        let integral =
            matches!(desc.kind, lambda_dsp::ParamKind::Continuous) || value.fract() == 0.0;
        if value.is_nan() || !(desc.min..=desc.max).contains(&value) || !integral {
            return Err(crate::Error::InvalidParameter(id));
        }
    }
    Ok(())
}
