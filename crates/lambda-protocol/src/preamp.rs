//! Remote preamps in the host report: what each known target offers, its
//! true state, whether this engine changes it, the gain compensation of the
//! engine inputs, and the preamp driver packages.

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
    /// Key 4: how long a pad change takes to settle, ms. The host waits
    /// this long after a pad change before it sends a change that raises
    /// the level. Absent: 0.
    #[cbor(n(4), default, skip_if = "is_zero")]
    pub pad_settle_ms: u32,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "the derive's skip_if passes a reference"
)]
const fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// The most gain spans of an offer.
pub const MAX_GAIN_SPANS: usize = 8;
/// The most gain values of an offer, over all its spans.
pub const MAX_GAIN_VALUES: usize = 512;

/// Why an offer is refused ([`PreampOffer::check`]). An input with a bad
/// offer takes no value. CDDL `offer-fault`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum OfferFault {
    /// A limit or a step is not finite.
    #[n(0)]
    NotFinite,
    /// A span or the high-pass range has its limits the wrong way round,
    /// or the spans are not in ascending order.
    #[n(1)]
    Order,
    /// A step is below 0, or 0 in a span of more than one value.
    #[n(2)]
    Step,
    /// More than [`MAX_GAIN_SPANS`] spans.
    #[n(3)]
    Spans,
    /// More than [`MAX_GAIN_VALUES`] gain values.
    #[n(4)]
    Values,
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
    /// Checks the offer before use: finite numbers, limits in order,
    /// ascending spans, a step above 0 unless the span is one value, at
    /// most [`MAX_GAIN_SPANS`] spans and [`MAX_GAIN_VALUES`] gain values.
    ///
    /// # Errors
    ///
    /// The first fault of the offer.
    pub fn check(&self) -> Result<(), OfferFault> {
        if self.gain.len() > MAX_GAIN_SPANS {
            return Err(OfferFault::Spans);
        }
        let mut values = 0_usize;
        let mut below = f32::NEG_INFINITY;
        for span in &self.gain {
            if ![span.min, span.max, span.step]
                .iter()
                .all(|n| n.is_finite())
            {
                return Err(OfferFault::NotFinite);
            }
            let width = f64::from(span.max) - f64::from(span.min);
            if width < 0.0 || span.min < below {
                return Err(OfferFault::Order);
            }
            let step = f64::from(span.step);
            if step < 0.0 || (width > 0.0 && step <= 0.0) {
                return Err(OfferFault::Step);
            }
            values += if width > 0.0 {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "the count is finite, not negative, and capped before the cast"
                )]
                let more = ((width + 1e-3) / step).floor().min(1e9) as usize;
                more + 1
            } else {
                1
            };
            below = span.max;
        }
        if values > MAX_GAIN_VALUES {
            return Err(OfferFault::Values);
        }
        if let Some(range) = self.high_pass {
            if !(range.min_hz.is_finite() && range.max_hz.is_finite()) {
                return Err(OfferFault::NotFinite);
            }
            if range.min_hz > range.max_hz {
                return Err(OfferFault::Order);
            }
        }
        Ok(())
    }

    /// Every gain value, ascending, rounded to 0.01 dB. It ends for every
    /// offer, also one that [`PreampOffer::check`] refuses: at most
    /// [`MAX_GAIN_VALUES`] values, and none of a span that is not finite.
    pub fn gain_steps(&self) -> Vec<f32> {
        let mut steps = Vec::new();
        for span in &self.gain {
            if ![span.min, span.max, span.step]
                .iter()
                .all(|n| n.is_finite())
            {
                continue;
            }
            let mut db = span.min;
            let mut index = 0.0_f32;
            while db <= span.max + 1e-3 && steps.len() < MAX_GAIN_VALUES {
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

/// One installed preamp driver package. CDDL `driver-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DriverReport {
    /// Key 0: the package name, the identity.
    #[n(0)]
    pub name: String,
    /// Key 1: the display name, from the manifest. Empty when the
    /// manifest does not read.
    #[n(1)]
    pub title: String,
    /// Key 2: the version, from the manifest. Empty when the manifest does
    /// not read.
    #[n(2)]
    pub version: String,
    /// Key 3: the state.
    #[n(3)]
    pub state: DriverState,
    /// Key 4: messages and values that the host dropped since it started:
    /// not the schema, not finite, out of the offer, or over a limit.
    #[n(4)]
    pub dropped: u64,
    /// Key 5: gains in range that are not an offered value: shown as the
    /// box reports them and counted as a fault of the driver.
    #[n(5)]
    pub off_offer: u64,
    /// Key 6: how often the host started the driver since it started.
    #[n(6)]
    pub starts: u64,
    /// Key 7: the inputs whose offer is refused. Absent: none.
    #[cbor(n(7), default, skip_if = "Vec::is_empty")]
    pub bad_offers: Vec<BadOffer>,
    /// Key 8: the text settings that the manifest lists, in its order, so
    /// that a client can offer a field for each before a value is stored.
    /// Absent: the manifest has none, or does not read.
    #[cbor(n(8), default, skip_if = "Vec::is_empty")]
    pub settings: Vec<ManifestSetting>,
}

/// One text setting that a driver's manifest lists. CDDL
/// `manifest-setting`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ManifestSetting {
    /// Key 0: the key, as `HostChange::DriverSetting` names it.
    #[n(0)]
    pub key: String,
    /// Key 1: the label of its text field.
    #[n(1)]
    pub title: String,
}

/// The state of a driver package. CDDL `driver-state`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum DriverState {
    /// The operator has not turned it on.
    #[n(0)]
    Off,
    /// A file of the package changed since the operator turned it on: it
    /// is off until it is turned on again.
    #[n(1)]
    Changed,
    /// It cannot run here, with the reason: another platform, a protocol
    /// that the host does not support, or a manifest that is not valid.
    #[n(2)]
    Unusable(#[n(0)] String),
    /// The host starts it and waits for its hello.
    #[n(3)]
    Starting,
    /// It runs.
    #[n(4)]
    Running,
    /// It stopped, with the reason. The host starts it again with a
    /// back-off; after 5 starts in a minute it stays stopped until the
    /// operator starts it (`HostRequest::StartDriver`).
    #[n(5)]
    Stopped(#[n(0)] String),
}

/// An input whose offer the host refuses. CDDL `bad-offer`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct BadOffer {
    /// The device ID.
    #[n(0)]
    pub device: String,
    /// The input.
    #[n(1)]
    pub input: u16,
    /// Why.
    #[n(2)]
    pub fault: OfferFault,
}

/// The hash of every file of a driver package, as the host took it when
/// the operator turned the driver on. CDDL `package-hash`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(transparent)]
pub struct PackageHash(#[cbor(n(0), with = "minicbor::bytes")] pub [u8; 32]);

/// The host settings of one driver package. CDDL `driver-setting`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DriverSettings {
    /// Key 0: the package name.
    #[n(0)]
    pub name: String,
    /// Key 1: the package hash while the driver is on: it runs only while
    /// the package has this hash. Absent: off.
    #[n(1)]
    pub on: Option<PackageHash>,
    /// Key 2: the values of its text settings, by key. Absent: none.
    #[cbor(n(2), default, skip_if = "Vec::is_empty")]
    pub values: Vec<DriverValue>,
}

/// One text setting value of a driver. CDDL `driver-value`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct DriverValue {
    /// The key, as in the manifest.
    #[n(0)]
    pub key: String,
    /// The text.
    #[n(1)]
    pub value: String,
}
