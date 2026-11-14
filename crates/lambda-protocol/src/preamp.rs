//! Remote preamps in the host report: what each known target offers, its
//! true state, whether this engine changes it, and the gain compensation
//! of the engine inputs.

use lambda_model::{IoChannel, PreampTarget, PreampValue, PreampValues};
use minicbor::{Decode, Encode};

/// A run of gain values that a device offers: `min`, then each `step` up
/// to `max`. `min == max` is one value. CDDL `gain-span`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(array)]
pub struct GainSpan {
    /// The lowest gain, dB.
    #[cbor(n(0), with = "lambda_model::cbor::float")]
    pub min: f32,
    /// The highest gain, dB.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub max: f32,
    /// The step, dB. Above 0 unless `min == max`.
    #[cbor(n(2), with = "lambda_model::cbor::float")]
    pub step: f32,
}

/// What a preamp offers. CDDL `preamp-offer`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PreampOffer {
    /// Key 0: the gain values, in ascending spans. Empty: no gain control.
    #[n(0)]
    pub gain: Vec<GainSpan>,
    /// Key 1: true if the preamp has a pad.
    #[n(1)]
    pub pad: bool,
    /// Key 2: true if the preamp has phantom power.
    #[n(2)]
    pub phantom: bool,
    /// Key 3: the high-pass frequencies. Absent: no high-pass filter.
    #[n(3)]
    pub high_pass: Option<HighPassRange>,
}

/// The lowest and highest high-pass frequency of a preamp, Hz. CDDL
/// `high-pass-range`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(array)]
pub struct HighPassRange {
    /// The lowest frequency, Hz.
    #[cbor(n(0), with = "lambda_model::cbor::float")]
    pub min_hz: f32,
    /// The highest frequency, Hz.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub max_hz: f32,
}

impl PreampOffer {
    /// Every gain value, ascending, rounded to 0.01 dB.
    pub fn gain_steps(&self) -> Vec<f32> {
        let mut steps = Vec::new();
        for span in &self.gain {
            let mut db = span.min;
            let mut index = 0.0_f32;
            while db <= span.max + 1e-3 {
                steps.push(db);
                if span.step <= 0.0 {
                    break;
                }
                index += 1.0;
                db = (span.step.mul_add(index, span.min) * 100.0).round() / 100.0;
            }
        }
        steps
    }

    /// The offered gain nearest to `db`, or `db` without gain values.
    pub fn nearest_gain(&self, db: f32) -> f32 {
        self.gain_steps()
            .into_iter()
            .min_by(|a, b| (a - db).abs().total_cmp(&(b - db).abs()))
            .unwrap_or(db)
    }

    /// The offered high-pass frequency nearest to `hz`: clamped to the
    /// range, or off without a filter.
    pub fn nearest_high_pass(&self, hz: Option<f32>) -> Option<f32> {
        let range = self.high_pass?;
        hz.map(|hz| hz.clamp(range.min_hz, range.max_hz))
    }
}

/// One preamp target that a backend of the host knows. CDDL
/// `preamp-report`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PreampReport {
    /// Key 0: the physical input.
    #[n(0)]
    pub target: PreampTarget,
    /// Key 1: the display name, for example "Stage box 1 · In 3".
    #[n(1)]
    pub name: String,
    /// Key 2: the engine inputs that it feeds now. Empty: none.
    #[n(2)]
    pub inputs: Vec<IoChannel>,
    /// Key 3: what it offers.
    #[n(3)]
    pub offer: PreampOffer,
    /// Key 4: the device's true values. Absent: the device does not
    /// answer (Offline).
    #[n(4)]
    pub state: Option<PreampValues>,
    /// Key 5: true if this engine changes the device: the host settings
    /// make it the owner, it is in control of its protected pair, and the
    /// device takes its values. False: the values are read-only here.
    #[n(5)]
    pub owner: bool,
    /// Key 6: the owner's values that the device has not confirmed: sent
    /// and not in its report after a second, or held back behind such a
    /// value (a change that raises the level waits for one that lowers
    /// it). The host sends them again with a back-off. Absent: none.
    #[cbor(n(6), default, skip_if = "Vec::is_empty")]
    pub unconfirmed: Vec<PreampValue>,
    /// Key 7: the show's phantom power, while this engine is the owner and
    /// the device's phantom power differs from it. The host does not switch
    /// it: only an operator's own phantom edit does (architecture 8.10).
    /// Absent: they agree, or this engine is not the owner.
    #[n(7)]
    pub phantom_differs: Option<bool>,
}

/// The gain compensation of the engine inputs: the offset of each input
/// that has one, the reports that came late, and the device reports that
/// the host dropped. The host keeps the
/// offsets outside the show. CDDL `compensation-report`.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CompensationReport {
    /// Key 0: each engine input whose offset is not 0, in input order.
    #[n(0)]
    pub offsets: Vec<InputOffset>,
    /// Key 1: gain steps whose compensation the engine applied after the
    /// step's frame: at the next block instead. From engine start.
    #[n(1)]
    pub late: u64,
    /// Key 2: the most frames by which one of them came late.
    #[n(2)]
    pub late_frames: u64,
    /// Key 3: device reports that the host dropped since it started: not
    /// in the draft schema, not finite, or outside what the device offers.
    #[n(3)]
    pub rejected: u64,
}

/// The compensation offset of one engine input. CDDL `input-offset`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(array)]
pub struct InputOffset {
    /// The engine input.
    #[n(0)]
    pub input: IoChannel,
    /// The digital gain that the engine applies to it, dB: the opposite of
    /// the analogue gain steps since the reference.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub db: f32,
}
