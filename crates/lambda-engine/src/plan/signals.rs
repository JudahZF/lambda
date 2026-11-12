//! The signal generator and talkback of a plan (`spec/dsp/generator.md`).
//!
//! One task of the first layer (the signals task) owns this state and
//! writes the two mono buffers once per block; the destination buses read
//! them in later layers and sum them before their trim, with no
//! compensation delay. Every plan holds the state, also a plan in which no
//! bus reads it, and a new plan takes it over at install, so a recompile
//! does not click a running tone and does not restart the noise.

use lambda_dsp::SampleRate;
use lambda_dsp::base::{GainStage, Mute, sum_into};
use lambda_dsp::generator::{Generator, GeneratorKind};
use lambda_model::{GeneratorParam, ParamValue, Show, TalkbackParam};

use super::Planar;

/// The signals that a bus sums.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Reads {
    /// The generator.
    pub(super) generator: bool,
    /// Talkback.
    pub(super) talkback: bool,
}

/// What the signals task of a plan runs. Made by the layout.
#[derive(Debug, Default)]
pub(super) struct SignalsPlan {
    /// True if a bus of the plan reads the generator.
    pub(super) generator: bool,
    /// The backend input of talkback, if a bus of the plan reads talkback
    /// and the input is in the I/O.
    pub(super) talkback: Option<usize>,
}

impl SignalsPlan {
    /// True if the plan has a signals task.
    pub(super) fn runs(&self) -> bool {
        self.generator || self.talkback.is_some()
    }
}

/// The generator, the talkback stages and this block of each.
#[derive(Debug)]
pub(super) struct Signals {
    generator: Generator,
    talk_level: GainStage,
    talk_on: Mute,
    /// This block of the generator, valid while `generating`.
    tone: Box<[f32]>,
    /// This block of talkback, valid while `talking`.
    talk: Box<[f32]>,
    generating: bool,
    talking: bool,
}

impl Signals {
    /// The state of `show`, settled. Without `fade` (a plan with no plan
    /// before it: an engine start) both are off, whatever the show holds;
    /// with it, an on switch ramps up. Allocates.
    pub(super) fn new(rate: SampleRate, frames: usize, show: &Show, fade: bool) -> Self {
        let values = &show.generator;
        let mut generator = Generator::new(rate);
        generator.set_kind(values.kind);
        generator.set_frequency(values.freq_hz);
        generator.set_level_db(values.level_db);
        generator.reset();
        generator.set_on(fade && values.on);
        let mut talk_on = Mute::new(rate);
        talk_on.set_muted(true);
        talk_on.reset();
        talk_on.set_muted(!(fade && show.talkback.on));
        Self {
            generator,
            talk_level: GainStage::new(rate, show.talkback.level_db),
            talk_on,
            tone: vec![0.0; frames].into_boxed_slice(),
            talk: vec![0.0; frames].into_boxed_slice(),
            generating: false,
            talking: false,
        }
    }

    /// Sets one generator parameter. A value of the wrong kind is ignored.
    pub(super) fn set_generator(&mut self, param: GeneratorParam, value: ParamValue) {
        let generator = &mut self.generator;
        match (param, value) {
            (GeneratorParam::On, ParamValue::Switch(on)) => generator.set_on(on),
            (GeneratorParam::Kind, ParamValue::Number(code)) => {
                if let Some(kind) = GeneratorKind::from_number(code) {
                    generator.set_kind(kind);
                }
            }
            (GeneratorParam::Frequency, ParamValue::Number(hz)) => generator.set_frequency(hz),
            (GeneratorParam::Level, ParamValue::Number(db)) => generator.set_level_db(db),
            _ => {}
        }
    }

    /// Sets one talkback parameter: the level ramps over 10 ms, on and off
    /// over 5 ms. A value of the wrong kind is ignored.
    pub(super) fn set_talkback(&mut self, param: TalkbackParam, value: ParamValue) {
        match (param, value) {
            (TalkbackParam::On, ParamValue::Switch(on)) => self.talk_on.set_muted(!on),
            (TalkbackParam::Level, ParamValue::Number(db)) => self.talk_level.set_gain_db(db),
            _ => {}
        }
    }

    /// The signals task: renders the generator if a bus reads it, and
    /// takes the talkback input through its level and on stages if a bus
    /// reads it. A silent signal writes nothing: off costs one check.
    pub(super) fn run(&mut self, plan: &SignalsPlan, input: &Planar) {
        self.generating = plan.generator && self.generator.render(&mut self.tone);
        self.talking = match plan.talkback {
            Some(channel) if self.talk_on.settled() != Some(0.0) => {
                self.talk.copy_from_slice(input.channel(channel));
                self.talk_level.process(&mut self.talk);
                self.talk_on.process(&mut self.talk);
                true
            }
            _ => false,
        };
    }

    /// Adds this block of each signal that `reads` names to every side of
    /// `bus` at unity: after its strip sources, before its trim.
    pub(super) fn mix(&self, reads: Reads, bus: &mut Planar) {
        for (reads, active, signal) in [
            (reads.generator, self.generating, &self.tone),
            (reads.talkback, self.talking, &self.talk),
        ] {
            if reads && active {
                for side in bus.iter_mut() {
                    sum_into(signal, 1.0, side);
                }
            }
        }
    }
}
