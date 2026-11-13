//! Value scales: how a control position maps to a parameter value, and how
//! a value reads.
//!
//! Base strip parameters use the model's ranges (`lambda_model::range`).
//! FX parameters use their catalogue descriptor: range, taper and unit.

use lambda_model::{ParamDesc, Taper, Unit, range};

/// How a position maps to a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    /// Equal steps of position give equal steps of value.
    Linear,
    /// Equal steps of position give equal ratios of value. The minimum is
    /// above 0.
    Log,
    /// A console fader: fine near 0 dB, coarse below -40 dB, off at the
    /// bottom.
    Fader,
}

/// How a value reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Decibels. `-inf` reads "Off".
    Db,
    /// Hertz and kilohertz.
    Hz,
    /// Milliseconds and seconds.
    Ms,
    /// A ratio such as 4.0:1.
    Ratio,
    /// Percent.
    Percent,
    /// Semitones: +7 st.
    Semitones,
    /// Cents: +9 ct.
    Cents,
    /// Beats per minute.
    Bpm,
    /// Degrees of phase.
    Degrees,
    /// Pan or balance: L50, C, R50.
    Pan,
    /// A plain number.
    Plain,
}

/// A parameter scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    /// The lowest value. `-inf` only for [`Curve::Fader`].
    pub min: f32,
    /// The highest value.
    pub max: f32,
    /// The position mapping.
    pub curve: Curve,
    /// The reading.
    pub format: Format,
}

/// Fader positions of named levels, bottom to top: (dB, position).
const FADER_POINTS: [(f32, f32); 8] = [
    (-100.0, 0.0),
    (-60.0, 0.05),
    (-40.0, 0.15),
    (-30.0, 0.25),
    (-20.0, 0.4),
    (-10.0, 0.6),
    (0.0, 0.8),
    (10.0, 1.0),
];

/// Fader positions below this are off (`-inf` dB).
const FADER_OFF: f32 = 0.01;

impl Scale {
    /// Channel and bus faders, send levels and the cue level.
    pub const FADER: Self = Self {
        min: f32::NEG_INFINITY,
        max: *range::FADER_DB.end(),
        curve: Curve::Fader,
        format: Format::Db,
    };
    /// Channel trim.
    pub const TRIM: Self = Self {
        min: *range::TRIM_DB.start(),
        max: *range::TRIM_DB.end(),
        curve: Curve::Linear,
        format: Format::Db,
    };
    /// Alignment delay.
    pub const ALIGN: Self = Self {
        min: *range::ALIGN_MS.start(),
        max: *range::ALIGN_MS.end(),
        curve: Curve::Linear,
        format: Format::Ms,
    };
    /// Pan or balance.
    pub const PAN: Self = Self {
        min: *range::PAN.start(),
        max: *range::PAN.end(),
        curve: Curve::Linear,
        format: Format::Pan,
    };

    /// The scale of a continuous FX parameter.
    pub fn fx(desc: &ParamDesc) -> Self {
        let curve = match desc.taper {
            _ if desc.min == f32::NEG_INFINITY => Curve::Fader,
            Taper::Linear => Curve::Linear,
            Taper::Log => Curve::Log,
        };
        let format = match desc.unit {
            Unit::Db => Format::Db,
            Unit::Hz => Format::Hz,
            Unit::Ms => Format::Ms,
            Unit::Ratio => Format::Ratio,
            Unit::Percent => Format::Percent,
            Unit::Semitones => Format::Semitones,
            Unit::Cents => Format::Cents,
            Unit::Bpm => Format::Bpm,
            Unit::Degrees => Format::Degrees,
            Unit::None => Format::Plain,
        };
        Self {
            min: desc.min,
            max: desc.max,
            curve,
            format,
        }
    }

    /// The position of `value`, 0 to 1.
    pub fn position(&self, value: f32) -> f32 {
        let value = value.clamp(self.min, self.max);
        let position = match self.curve {
            Curve::Linear => (value - self.min) / (self.max - self.min),
            Curve::Log => (value / self.min).ln() / (self.max / self.min).ln(),
            Curve::Fader => interpolate(&FADER_POINTS, value, |(db, pos)| (db, pos)),
        };
        if position.is_nan() {
            0.0
        } else {
            position.clamp(0.0, 1.0)
        }
    }

    /// The value at `position`, 0 to 1.
    pub fn value(&self, position: f32) -> f32 {
        let position = position.clamp(0.0, 1.0);
        let value = match self.curve {
            Curve::Linear => self.min + position * (self.max - self.min),
            Curve::Log => self.min * (self.max / self.min).powf(position),
            Curve::Fader if position < FADER_OFF => f32::NEG_INFINITY,
            Curve::Fader => interpolate(&FADER_POINTS, position, |(db, pos)| (pos, db)),
        };
        value.clamp(self.min, self.max)
    }

    /// The reading of `value`, with its unit.
    pub fn label(&self, value: f32) -> String {
        match self.format {
            Format::Db if value == f32::NEG_INFINITY => "Off".to_owned(),
            Format::Db if self.min < 0.0 && value >= 0.05 => format!("+{value:.1} dB"),
            Format::Db => format!("{value:.1} dB"),
            Format::Hz if value >= 1000.0 => format!("{:.2} kHz", value / 1000.0),
            Format::Hz => format!("{value:.0} Hz"),
            Format::Ms if value >= 1000.0 => format!("{:.2} s", value / 1000.0),
            Format::Ms if value >= 100.0 => format!("{value:.0} ms"),
            Format::Ms if value >= 10.0 => format!("{value:.1} ms"),
            Format::Ms => format!("{value:.2} ms"),
            Format::Ratio => format!("{value:.1}:1"),
            Format::Percent => format!("{value:.0}%"),
            Format::Semitones => format!("{value:+.1} st"),
            Format::Cents => format!("{value:+.0} ct"),
            Format::Bpm => format!("{value:.1} BPM"),
            Format::Degrees => format!("{value:.0}°"),
            Format::Pan => pan_label(value),
            Format::Plain => format!("{value:.2}"),
        }
    }
}

/// Pan as an operator reads it: L50, C, R50.
fn pan_label(pan: f32) -> String {
    let rounded = pan.round();
    if rounded == 0.0 {
        "C".to_owned()
    } else if rounded < 0.0 {
        format!("L{:.0}", -rounded)
    } else {
        format!("R{rounded:.0}")
    }
}

/// A fader level as a strip shows it: `-6.0`, `+2.5`, `Off`.
pub fn fader_label(db: f32) -> String {
    if db == f32::NEG_INFINITY {
        "Off".to_owned()
    } else if db >= 0.05 {
        format!("+{db:.1}")
    } else {
        format!("{db:.1}")
    }
}

/// Piecewise-linear interpolation through `points`, read as (x, y) by
/// `pick`. Clamps outside the first and last points.
fn interpolate(points: &[(f32, f32)], x: f32, pick: impl Fn((f32, f32)) -> (f32, f32)) -> f32 {
    let mut previous = pick(points[0]);
    if x <= previous.0 {
        return previous.1;
    }
    for point in &points[1..] {
        let (x1, y1) = pick(*point);
        if x <= x1 {
            let (x0, y0) = previous;
            return y0 + (x - x0) / (x1 - x0) * (y1 - y0);
        }
        previous = (x1, y1);
    }
    previous.1
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the end points are exact")]
mod tests {
    use super::*;

    /// The fader taper is monotonic, reaches off at the bottom and +10 dB at
    /// the top, puts 0 dB at 80% of the travel, and round-trips.
    #[test]
    fn fader_taper_is_monotonic_and_round_trips() {
        let fader = Scale::FADER;
        assert_eq!(fader.value(0.0), f32::NEG_INFINITY);
        assert_eq!(fader.position(f32::NEG_INFINITY), 0.0);
        assert_eq!(fader.value(1.0), 10.0);
        assert!((fader.position(0.0) - 0.8).abs() < 1e-6);
        let mut last = f32::NEG_INFINITY;
        for step in 1..=100u8 {
            let position = f32::from(step) / 100.0;
            let db = fader.value(position);
            assert!(db >= last, "not monotonic at {position}");
            assert!((fader.position(db) - position).abs() < 1e-4);
            last = db;
        }
    }

    /// A log taper puts the geometric mean of the range at mid travel.
    #[test]
    fn log_taper_centres_the_geometric_mean() {
        let scale = Scale {
            min: 20.0,
            max: 20_000.0,
            curve: Curve::Log,
            format: Format::Hz,
        };
        assert!((scale.value(0.5) - 632.455_5).abs() < 0.01);
        assert!((scale.position(632.455_5) - 0.5).abs() < 1e-5);
        assert_eq!(scale.label(1_000.0), "1.00 kHz");
    }
}
