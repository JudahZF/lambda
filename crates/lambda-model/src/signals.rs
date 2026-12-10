//! The signal generator and talkback of a show (`spec/dsp/generator.md`).
//!
//! Each is one part of the show, not a list: it has no ID. Each feeds a
//! set of destination buses, and enters them before their trim. The
//! destinations, the talkback input and dim on talkback are structure
//! (edits); the on switches, the generator's kind, frequency and level and
//! the talkback level are parameters. Scenes never store the parameters and
//! the recall safes do not hold them, so a recall never starts a tone or
//! opens talkback. The engine clears both on switches in a show that it
//! loads or starts with.

use lambda_catalogue::generator::{DEFAULT_FREQ_HZ, DEFAULT_LEVEL_DB, GeneratorKind};
use minicbor::{Decode, Encode};

use crate::cue::CueId;
use crate::error::ModelError;
use crate::id::BusId;
use crate::param::{ParamRef, ParamValue, ValueSpec, range};
use crate::patch::IoChannel;
use crate::show::Show;

/// A source of buses that is not a strip. CDDL `signal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum Signal {
    /// The signal generator.
    #[n(0)]
    Generator,
    /// Talkback.
    #[n(1)]
    Talkback,
}

/// The signal generator. Absent in the document at its default. CDDL
/// `generator`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Generator {
    /// Key 0: what it plays.
    #[cbor(n(0), with = "kind")]
    pub kind: GeneratorKind,
    /// Key 1: the sine frequency in Hz (see [`range::GENERATOR_HZ`]).
    #[cbor(n(1), with = "crate::cbor::float")]
    pub freq_hz: f32,
    /// Key 2: the level in dBFS: the sine peak, the noise RMS (see
    /// [`range::GENERATOR_DB`]).
    #[cbor(n(2), with = "crate::cbor::float")]
    pub level_db: f32,
    /// Key 3: true while it plays. The engine clears it at a load and a
    /// start.
    #[n(3)]
    pub on: bool,
    /// Key 4: the destination buses, each at most once.
    #[n(4)]
    pub buses: Vec<BusId>,
}

impl Default for Generator {
    fn default() -> Self {
        Self {
            kind: GeneratorKind::Sine,
            freq_hz: DEFAULT_FREQ_HZ,
            level_db: DEFAULT_LEVEL_DB,
            on: false,
            buses: Vec::new(),
        }
    }
}

/// Talkback: one backend input to chosen buses. Absent in the document at
/// its default. CDDL `talkback`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Talkback {
    /// Key 0: the backend input channel, or none. It is not a show channel.
    #[n(0)]
    pub input: Option<IoChannel>,
    /// Key 1: the level in dB (see [`range::TALKBACK_DB`]).
    #[cbor(n(1), with = "crate::cbor::float")]
    pub level_db: f32,
    /// Key 2: true while it talks. The engine clears it at a load and a
    /// start, and when the client that turned it on detaches.
    #[n(2)]
    pub on: bool,
    /// Key 3: the destination buses, each at most once.
    #[n(3)]
    pub buses: Vec<BusId>,
    /// Key 4: true if the cue bus of the client that talks is dimmed while
    /// talkback is on.
    #[n(4)]
    pub dim_cue: bool,
}

impl Default for Talkback {
    fn default() -> Self {
        Self {
            input: None,
            level_db: 0.0,
            on: false,
            buses: Vec::new(),
            dim_cue: true,
        }
    }
}

/// A parameter of the generator. Scenes do not store them. CDDL
/// `generator-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum GeneratorParam {
    /// On or off.
    #[n(0)]
    On,
    /// The kind, by its code as a whole number.
    #[n(1)]
    Kind,
    /// The sine frequency.
    #[n(2)]
    Frequency,
    /// The level.
    #[n(3)]
    Level,
}

/// A parameter of talkback. Scenes do not store them. CDDL
/// `talkback-param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum TalkbackParam {
    /// On or off.
    #[n(0)]
    On,
    /// The level.
    #[n(1)]
    Level,
}

/// Codec for a [`GeneratorKind`] as its code.
mod kind {
    use lambda_catalogue::generator::GeneratorKind;
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "a minicbor `with` codec takes a reference"
    )]
    pub fn encode<Ctx, W: Write>(
        kind: &GeneratorKind,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u8(kind.code())?.ok()
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<GeneratorKind, DecodeError> {
        let position = d.position();
        let code = d.u8()?;
        GeneratorKind::from_code(code)
            .ok_or_else(|| DecodeError::unknown_variant(i64::from(code)).at(position))
    }
}

impl Show {
    /// The current value of a generator or talkback parameter and the
    /// values that it accepts.
    ///
    /// # Errors
    ///
    /// [`ModelError::NoSuchParam`] for a parameter of neither.
    pub(crate) fn signal_param(
        &self,
        target: &ParamRef,
    ) -> Result<(ParamValue, ValueSpec), ModelError> {
        use ParamValue::{Number, Switch};
        let number = |range| ValueSpec::Number {
            range,
            whole: false,
        };
        Ok(match *target {
            ParamRef::Generator(param) => {
                let generator = &self.generator;
                match param {
                    GeneratorParam::On => (Switch(generator.on), ValueSpec::Switch),
                    GeneratorParam::Kind => (
                        Number(f32::from(generator.kind.code())),
                        ValueSpec::Number {
                            range: 0.0..=2.0,
                            whole: true,
                        },
                    ),
                    GeneratorParam::Frequency => {
                        (Number(generator.freq_hz), number(range::GENERATOR_HZ))
                    }
                    GeneratorParam::Level => {
                        (Number(generator.level_db), number(range::GENERATOR_DB))
                    }
                }
            }
            ParamRef::Talkback(TalkbackParam::On) => (Switch(self.talkback.on), ValueSpec::Switch),
            ParamRef::Talkback(TalkbackParam::Level) => {
                (Number(self.talkback.level_db), number(range::TALKBACK_DB))
            }
            _ => return Err(ModelError::NoSuchParam(*target)),
        })
    }

    /// The destination buses of `signal`.
    pub fn signal_buses(&self, signal: Signal) -> &[BusId] {
        match signal {
            Signal::Generator => &self.generator.buses,
            Signal::Talkback => &self.talkback.buses,
        }
    }

    /// True while dim acts on `cue`: its Dim switch is on, or talkback is
    /// on with its dim option set and `talker` is `cue`. `talker` is the
    /// cue bus of the client that holds talkback on (Cue A for none): the
    /// engine knows it, the show does not.
    pub fn acting_dim(&self, cue: CueId, talker: CueId) -> bool {
        self.cue_bus(cue).dim || (self.talkback.on && self.talkback.dim_cue && talker == cue)
    }

    /// Makes `bus` a destination of `signal`, or not. A bus that already is
    /// (or is not) a destination stays so.
    pub(crate) fn set_signal_bus(
        &mut self,
        signal: Signal,
        bus: BusId,
        on: bool,
    ) -> Result<(), ModelError> {
        self.bus(bus)?;
        let buses = match signal {
            Signal::Generator => &mut self.generator.buses,
            Signal::Talkback => &mut self.talkback.buses,
        };
        if on && !buses.contains(&bus) {
            buses.push(bus);
        } else if !on {
            buses.retain(|listed| *listed != bus);
        }
        Ok(())
    }

    /// Removes a removed bus from both destination sets.
    pub(crate) fn remove_signal_bus(&mut self, bus: BusId) {
        self.generator.buses.retain(|listed| *listed != bus);
        self.talkback.buses.retain(|listed| *listed != bus);
    }

    /// Checks the destinations (they exist and occur once) and the
    /// parameter ranges of both.
    pub(crate) fn check_signals(&self) -> Result<(), ModelError> {
        for signal in [Signal::Generator, Signal::Talkback] {
            let buses = self.signal_buses(signal);
            for (index, &bus) in buses.iter().enumerate() {
                if self.bus(bus).is_err() {
                    return Err(ModelError::SignalBus { signal, bus });
                }
                if buses[..index].contains(&bus) {
                    return Err(ModelError::DuplicateSignalBus { signal, bus });
                }
            }
        }
        let targets = [
            ParamRef::Generator(GeneratorParam::Frequency),
            ParamRef::Generator(GeneratorParam::Level),
            ParamRef::Talkback(TalkbackParam::Level),
        ];
        for target in targets {
            let (value, spec) = self.param(&target)?;
            spec.check(target, value)?;
        }
        Ok(())
    }
}
