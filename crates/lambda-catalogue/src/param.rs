//! Parameter descriptors.

/// The ID of a parameter. Unique and stable within one FX kind; it is the
/// key on the wire and in show files. Never reuse a removed ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParamId(pub u16);

/// The unit of a parameter value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
    /// Decibels. A minimum of `f32::NEG_INFINITY` means off.
    Db,
    /// Hertz.
    Hz,
    /// Milliseconds.
    Ms,
    /// A ratio such as a compression ratio: 4.0 means 4:1.
    Ratio,
    /// Percent, usually 0 to 100.
    Percent,
    /// Semitones of pitch: 12 is one octave.
    Semitones,
    /// Cents of pitch: 100 is one semitone.
    Cents,
    /// Beats per minute.
    Bpm,
    /// Degrees of phase: 360 is one turn.
    Degrees,
    /// No unit: a Q factor, a toggle or a choice index.
    None,
}

/// A part of an FX kind that owns some of its parameters, for example
/// band 2 of an EQ or voice A of the pitch shifter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParamGroup {
    /// The name shown to operators, for example `Band 2` or `Voice A`.
    pub name: &'static str,
    /// The position of the part in the kind, from 1. It is unique within
    /// the kind. Band `n` has index `n`, as in its keys (`band{n}_…`).
    pub index: u8,
}

/// How a UI maps a control position to a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Taper {
    /// Equal steps of position give equal steps of value.
    Linear,
    /// Equal steps of position give equal ratios of value. `min` is above 0.
    Log,
}

/// The value domain of a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParamKind {
    /// Any value in `min..=max`.
    Continuous,
    /// 0.0 is off, 1.0 is on.
    Toggle,
    /// A whole-number index into the labels, from 0.
    Choice(&'static [&'static str]),
}

/// The description of one parameter of a kernel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamDesc {
    /// The stable ID.
    pub id: ParamId,
    /// A stable `snake_case` key, unique within the kind. Ends in the unit
    /// where there is one, for example `freq_hz` or `threshold_db`.
    pub key: &'static str,
    /// The name shown to operators.
    pub name: &'static str,
    /// The unit of the value.
    pub unit: Unit,
    /// The lowest value.
    pub min: f32,
    /// The highest value.
    pub max: f32,
    /// The value of a new instance.
    pub default: f32,
    /// The UI mapping.
    pub taper: Taper,
    /// The value domain.
    pub kind: ParamKind,
    /// The part of the kind that owns the parameter, or `None` for a
    /// parameter of the whole kind.
    pub group: Option<ParamGroup>,
    /// The distance between allowed values, in the parameter unit, counted
    /// from `min`. `None` means any value in range. Toggles and choices
    /// have `None`: their kind already makes them whole numbers.
    pub step: Option<f32>,
}

impl ParamDesc {
    /// A continuous parameter with a linear taper.
    pub const fn linear(
        id: u16,
        key: &'static str,
        name: &'static str,
        unit: Unit,
        min: f32,
        max: f32,
        default: f32,
    ) -> Self {
        Self {
            id: ParamId(id),
            key,
            name,
            unit,
            min,
            max,
            default,
            taper: Taper::Linear,
            kind: ParamKind::Continuous,
            group: None,
            step: None,
        }
    }

    /// A continuous parameter with a logarithmic taper. `min` must be
    /// above 0.
    pub const fn log(
        id: u16,
        key: &'static str,
        name: &'static str,
        unit: Unit,
        min: f32,
        max: f32,
        default: f32,
    ) -> Self {
        Self {
            id: ParamId(id),
            key,
            name,
            unit,
            min,
            max,
            default,
            taper: Taper::Log,
            kind: ParamKind::Continuous,
            group: None,
            step: None,
        }
    }

    /// An on/off parameter.
    pub const fn toggle(id: u16, key: &'static str, name: &'static str, default_on: bool) -> Self {
        Self {
            id: ParamId(id),
            key,
            name,
            unit: Unit::None,
            min: 0.0,
            max: 1.0,
            default: if default_on { 1.0 } else { 0.0 },
            taper: Taper::Linear,
            kind: ParamKind::Toggle,
            group: None,
            step: None,
        }
    }

    /// A parameter that selects one of `labels`. `default` is a label index.
    #[allow(
        clippy::cast_precision_loss,
        reason = "label counts and indices are small"
    )]
    pub const fn choice(
        id: u16,
        key: &'static str,
        name: &'static str,
        labels: &'static [&'static str],
        default: u16,
    ) -> Self {
        Self {
            id: ParamId(id),
            key,
            name,
            unit: Unit::None,
            min: 0.0,
            max: labels.len().saturating_sub(1) as f32,
            default: default as f32,
            taper: Taper::Linear,
            kind: ParamKind::Choice(labels),
            group: None,
            step: None,
        }
    }

    /// The same parameter in the group `name`, at `index` from 1.
    #[must_use]
    pub const fn in_group(mut self, name: &'static str, index: u8) -> Self {
        self.group = Some(ParamGroup { name, index });
        self
    }

    /// The same parameter with allowed values `step` apart, from `min`.
    #[must_use]
    pub const fn with_step(mut self, step: f32) -> Self {
        self.step = Some(step);
        self
    }
}
