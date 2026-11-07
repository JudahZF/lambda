//! A rotary speaker. See `spec/dsp/rotary.md`.

use crate::{Kernel, KernelConfig, ParamDesc, ParamId, SampleRate, Unit};

/// A rotary speaker. Stub: it passes audio through until the kernel lands.
#[derive(Debug)]
pub struct Rotary;

impl Kernel for Rotary {
    const PARAMS: &'static [ParamDesc] = &[ParamDesc::linear(
        1,
        "mix_percent",
        "Mix",
        Unit::Percent,
        0.0,
        100.0,
        100.0,
    )];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(_config: &KernelConfig) -> Self {
        Self
    }

    fn set_param(&mut self, _id: ParamId, _value: f32) {}

    fn process(&mut self, _channels: &mut [&mut [f32]]) {}

    fn reset(&mut self) {}
}
