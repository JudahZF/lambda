//! The preamp model: its model choice and its parameters. The contract is
//! `spec/dsp/preamp_model.md`.

use crate::{ParamDesc, Unit};

const MODELS: &[&str] = &["Off", "Dual-stage valve", "Tube stage", "Transformer"];
const STAGE_ONE: &[&str] = &["Triode", "Pentode"];
const STAGE_TWO: &[&str] = &["Off", "Triode", "Pentode"];
const VOICES: &[&str] = &["Soft", "Warm", "Round", "Bright", "Crunch", "Hot"];

/// The parameters of the preamp model, IDs 1 to 10.
pub const PARAMS: [ParamDesc; 10] = [
    ParamDesc::choice(1, "model", "Model", MODELS, 0),
    ParamDesc::toggle(2, "in", "In", true),
    ParamDesc::linear(3, "drive_db", "Drive", Unit::Db, 0.0, 30.0, 10.0),
    ParamDesc::choice(4, "stage_one", "Stage one", STAGE_ONE, 0),
    ParamDesc::choice(5, "stage_two", "Stage two", STAGE_TWO, 0),
    ParamDesc::linear(6, "bias_percent", "Bias", Unit::Percent, 0.0, 100.0, 50.0),
    ParamDesc::toggle(7, "hi_drive", "Hi drive", false),
    ParamDesc::choice(8, "voice", "Voice", VOICES, 0),
    ParamDesc::linear(9, "hf_db", "HF", Unit::Db, -6.0, 6.0, 0.0),
    ParamDesc::linear(10, "output_db", "Output", Unit::Db, -24.0, 12.0, -10.0),
];

/// The model choice, parameter ID 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreampModelKind {
    /// No model: the engine leaves the stage out of the plan.
    Off,
    /// Two valve stages in series.
    DualValve,
    /// One valve stage with six voices.
    TubeStage,
    /// A solid-state input with an input transformer.
    Transformer,
}

impl PreampModelKind {
    /// The model with the value `code` of parameter 1, or `None` above 3.
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Off),
            1 => Some(Self::DualValve),
            2 => Some(Self::TubeStage),
            3 => Some(Self::Transformer),
            _ => None,
        }
    }

    /// The model of a value of parameter 1, or `None` if it is not a
    /// whole number from 0 to 3.
    pub fn from_number(value: f32) -> Option<Self> {
        if value.fract() != 0.0 || !(0.0..=3.0).contains(&value) {
            return None;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole number from 0 to 3"
        )]
        Self::from_code(value as u8)
    }

    /// The keys of the parameters of [`PARAMS`] that the model reads, after
    /// `model` and `in` (spec table "A model reads only its own").
    pub const fn reads(self) -> &'static [&'static str] {
        match self {
            Self::Off => &[],
            Self::DualValve => &[
                "drive_db",
                "stage_one",
                "stage_two",
                "bias_percent",
                "hi_drive",
                "hf_db",
                "output_db",
            ],
            Self::TubeStage => &["drive_db", "voice", "output_db"],
            Self::Transformer => &["drive_db", "hf_db", "output_db"],
        }
    }

    /// The value of parameter 1: 0 to 3.
    pub const fn code(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::DualValve => 1,
            Self::TubeStage => 2,
            Self::Transformer => 3,
        }
    }
}
