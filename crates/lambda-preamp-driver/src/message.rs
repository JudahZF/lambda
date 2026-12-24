//! The driver messages and their CBOR. CDDL: `spec/preamp-driver.cddl`.
//!
//! A message is the map `{ 0 => kind, 1 => body }`. A reader ignores a
//! kind and a map key that it does not know ([`Message::decode`] gives
//! `None` for an unknown kind).

use minicbor::data::Type;
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::Error;

/// The protocol number of this crate.
pub const PROTOCOL: u32 = 1;
/// The most bytes of one message, after its length.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// The most bytes of a device ID, a name or a version.
pub const MAX_TEXT_BYTES: usize = 128;
/// The most inputs of one box.
pub const MAX_INPUTS: usize = 128;
/// The most boxes of one driver.
pub const MAX_DEVICES: usize = 64;
/// The most gain spans of one offer.
pub const MAX_GAIN_SPANS: usize = 8;

/// A message from the host to the driver. CDDL `host-message`.
#[derive(Clone, Debug, PartialEq)]
pub enum HostMessage {
    /// Kind 0: the first message.
    Hello(HostHello),
    /// Kind 1: true on the engine in control, false on the engine that
    /// follows.
    InControl(bool),
    /// Kind 2: one value for one input.
    Set(Set),
}

/// A message from the driver to the host. CDDL `driver-message`.
#[derive(Clone, Debug, PartialEq)]
pub enum DriverMessage {
    /// Kind 3: the answer to the host hello.
    Hello(DriverHello),
    /// Kind 4: one box and its inputs.
    Device(Device),
    /// Kind 5: what the driver read from one box.
    State(State),
}

/// The host hello. CDDL `host-hello`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct HostHello {
    /// Key 0: the protocol numbers that the host supports.
    #[n(0)]
    pub protocols: Vec<u32>,
    /// Key 1: the driver's settings.
    #[n(1)]
    pub settings: Vec<SettingValue>,
    /// Key 2: a directory for the driver's own files. A driver does not
    /// write into its package folder.
    #[n(2)]
    pub state_dir: String,
}

impl HostHello {
    /// The value of the setting `key`, if the host gave one.
    pub fn setting(&self, key: &str) -> Option<&str> {
        (self.settings.iter())
            .find(|setting| setting.key == key)
            .map(|setting| setting.value.as_str())
    }
}

/// One setting value. CDDL `setting-value`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct SettingValue {
    /// The key, as in the manifest.
    #[n(0)]
    pub key: String,
    /// The text.
    #[n(1)]
    pub value: String,
}

/// The driver hello. CDDL `driver-hello`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DriverHello {
    /// Key 0: the driver's protocol number.
    #[n(0)]
    pub protocol: u32,
    /// Key 1: the name, as in the manifest.
    #[n(1)]
    pub name: String,
    /// Key 2: the version.
    #[n(2)]
    pub version: String,
}

/// The body of an `InControl`. CDDL `in-control`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct InControl {
    #[n(0)]
    on: bool,
}

/// One box. CDDL `device`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Device {
    /// Key 0: the identity, from the hardware (a serial number or a MAC
    /// address), not the name. 1 to [`MAX_TEXT_BYTES`] bytes.
    #[n(0)]
    pub id: String,
    /// Key 1: the display name.
    #[n(1)]
    pub name: String,
    /// Key 2: the inputs, at most [`MAX_INPUTS`].
    #[n(2)]
    pub inputs: Vec<Input>,
}

impl Device {
    /// Checks the limits of `docs/preamp-drivers.md` section 5.4: the texts,
    /// the input count, each input number once, and the gain spans of each
    /// offer.
    ///
    /// # Errors
    ///
    /// The first limit that the box breaks, in words.
    pub fn check(&self) -> Result<(), String> {
        if self.id.is_empty() || self.id.len() > MAX_TEXT_BYTES {
            return Err(format!("device ID of {} bytes", self.id.len()));
        }
        if self.inputs.len() > MAX_INPUTS {
            return Err(format!("{} inputs", self.inputs.len()));
        }
        let texts = std::iter::once(&self.name).chain(self.inputs.iter().map(|input| &input.name));
        if let Some(text) = texts.into_iter().find(|text| text.len() > MAX_TEXT_BYTES) {
            return Err(format!("a name of {} bytes", text.len()));
        }
        for (index, input) in self.inputs.iter().enumerate() {
            if self.inputs[..index]
                .iter()
                .any(|other| other.number == input.number)
            {
                return Err(format!("input {} twice", input.number));
            }
            if input.offer.gain.len() > MAX_GAIN_SPANS {
                return Err(format!(
                    "input {} has {} gain spans",
                    input.number,
                    input.offer.gain.len()
                ));
            }
        }
        Ok(())
    }
}

/// One input of a box. CDDL `input`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Input {
    /// Key 0: the 0-based input of the box.
    #[n(0)]
    pub number: u16,
    /// Key 1: the display name.
    #[n(1)]
    pub name: String,
    /// Key 2: what it offers.
    #[n(2)]
    pub offer: Offer,
    /// Key 3: where its audio enters this machine, if the driver knows
    /// (for example from the network's routing). Absent: not known.
    #[n(3)]
    pub route: Option<Route>,
}

/// Where the audio of a box input enters this machine. CDDL `route`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Route {
    /// Key 0: the local audio device, by its stable name: the Core Audio
    /// device UID on macOS, the JACK server name on Linux.
    #[n(0)]
    pub device: String,
    /// Key 1: the 0-based input channel of that device.
    #[n(1)]
    pub channel: u16,
}

/// What an input offers. CDDL `offer`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Offer {
    /// Key 0: the gain values, in ascending spans, at most
    /// [`MAX_GAIN_SPANS`]. Empty: no gain control.
    #[n(0)]
    pub gain: Vec<GainSpan>,
    /// Key 1: true if the input has a pad.
    #[n(1)]
    pub pad: bool,
    /// Key 2: true if the input has phantom power.
    #[n(2)]
    pub phantom: bool,
    /// Key 3: the high-pass range. Absent: no filter.
    #[n(3)]
    pub high_pass: Option<HighPass>,
    /// Key 4: how long a pad change takes to settle, ms. Absent: 0. The
    /// host waits this long before it sends a change that raises the level.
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

/// A run of gain values: `min`, then each `step` up to `max`. `min == max`
/// is one value. CDDL `gain-span`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(array)]
pub struct GainSpan {
    /// The lowest gain, dB.
    #[cbor(n(0), with = "float")]
    pub min: f32,
    /// The highest gain, dB.
    #[cbor(n(1), with = "float")]
    pub max: f32,
    /// The step, dB. Above 0 unless `min == max`.
    #[cbor(n(2), with = "float")]
    pub step: f32,
}

/// The lowest and highest high-pass frequency, Hz.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(array)]
pub struct HighPass {
    /// The lowest frequency, Hz.
    #[cbor(n(0), with = "float")]
    pub min_hz: f32,
    /// The highest frequency, Hz.
    #[cbor(n(1), with = "float")]
    pub max_hz: f32,
}

/// What the driver read from one box. CDDL `state`.
///
/// A driver that knows no box sends the empty state, [`State::EMPTY`]: no
/// device, no input, no boot number.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct State {
    /// Key 0: the box. Absent only in the empty state.
    #[n(0)]
    pub device: Option<String>,
    /// Key 1: one or more inputs of the box; none in the empty state.
    #[n(1)]
    pub inputs: Vec<InputState>,
    /// Key 2: the boot number of the box. Absent: the box has none.
    #[n(2)]
    pub boot: Option<u64>,
}

impl State {
    /// The state of a driver that knows no box.
    pub const EMPTY: Self = Self {
        device: None,
        inputs: Vec::new(),
        boot: None,
    };
}

/// What the driver read from one input. CDDL `input-state`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct InputState {
    /// Key 0: the input.
    #[n(0)]
    pub input: u16,
    /// Key 1: what the box reports. Absent: it does not answer.
    #[n(1)]
    pub values: Option<Values>,
    /// Key 2: the number of the newest set for this input that is over,
    /// such that every set for it with a number up to this one is over:
    /// written and then shown by a read (or its turn ended by its
    /// time-out), or dropped (replaced, expired or voided). 0: no numbered
    /// set arrived. The crate always sends it, from the same moment as the
    /// read of `values`. Absent: a driver that does not number, whose state
    /// confirms no value that the host set.
    #[n(2)]
    pub done: Option<u64>,
}

/// The values of an input. CDDL `values`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Values {
    /// Key 0: the gain, dB.
    #[cbor(n(0), with = "float")]
    pub gain_db: f32,
    /// Key 1: true while the pad is in.
    #[n(1)]
    pub pad: bool,
    /// Key 2: true while phantom power is on.
    #[n(2)]
    pub phantom: bool,
    /// Key 3: the high-pass frequency, Hz. Absent: off.
    #[cbor(n(3), with = "float_or_nil")]
    pub high_pass_hz: Option<f32>,
}

impl Values {
    /// The values with `value` set: the record that a box which writes a
    /// whole record must send.
    #[must_use]
    pub const fn with(mut self, value: Value) -> Self {
        match value {
            Value::Gain(db) => self.gain_db = db,
            Value::Pad(on) => self.pad = on,
            Value::Phantom(on) => self.phantom = on,
            Value::HighPass(hz) => self.high_pass_hz = hz,
        }
        self
    }

    /// True if these values show `value`: a gain within 0.01 dB, a
    /// high-pass frequency within 0.5 Hz.
    pub fn show(&self, value: Value) -> bool {
        match value {
            Value::Gain(db) => (self.gain_db - db).abs() <= 0.01,
            Value::Pad(on) => self.pad == on,
            Value::Phantom(on) => self.phantom == on,
            Value::HighPass(hz) => match (self.high_pass_hz, hz) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() <= 0.5,
                _ => false,
            },
        }
    }
}

/// One value for one input. CDDL `set`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Set {
    /// Key 0: the box.
    #[n(0)]
    pub device: String,
    /// Key 1: the input.
    #[n(1)]
    pub input: u16,
    /// Key 2: the value.
    #[n(2)]
    pub value: Value,
    /// Key 3: the sequence number, which rises with each set that the host
    /// sends to one driver process. A state's `done` answers it. Absent: a
    /// host that does not number; such a set is never in a `done`.
    #[n(3)]
    pub seq: Option<u64>,
}

/// One value of an input. CDDL `value`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum Value {
    /// The gain, dB.
    #[n(0)]
    Gain(#[cbor(n(0), with = "float")] f32),
    /// The pad.
    #[n(1)]
    Pad(#[n(0)] bool),
    /// Phantom power.
    #[n(2)]
    Phantom(#[n(0)] bool),
    /// The high-pass frequency, Hz, or off.
    #[n(3)]
    HighPass(#[cbor(n(0), with = "float_or_nil")] Option<f32>),
}

impl Value {
    /// True if `other` is the same kind of value (gain, pad, phantom or
    /// high-pass).
    pub const fn same_kind(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Gain(_), Self::Gain(_))
                | (Self::Pad(_), Self::Pad(_))
                | (Self::Phantom(_), Self::Phantom(_))
                | (Self::HighPass(_), Self::HighPass(_))
        )
    }
}

/// A message of one direction.
pub trait Message: Sized {
    /// The CBOR of the message.
    ///
    /// # Panics
    ///
    /// Never: writing to a vector cannot fail.
    fn encode(&self) -> Vec<u8>;

    /// Decodes one message. `None`: a kind that this crate does not know,
    /// which a reader ignores.
    ///
    /// # Errors
    ///
    /// [`Error::NotCbor`] when `bytes` are not one CBOR map with a kind,
    /// and [`Error::Invalid`] when the body of a known kind does not match
    /// the schema.
    fn decode(bytes: &[u8]) -> Result<Option<Self>, Error>;
}

impl Message for HostMessage {
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello(hello) => envelope(0, hello),
            Self::InControl(on) => envelope(1, &InControl { on: *on }),
            Self::Set(set) => envelope(2, set),
        }
    }

    fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        let (kind, body) = open(bytes)?;
        Ok(Some(match kind {
            0 => Self::Hello(body_of(kind, body)?),
            1 => Self::InControl(body_of::<InControl>(kind, body)?.on),
            2 => Self::Set(body_of(kind, body)?),
            _ => return Ok(None),
        }))
    }
}

impl Message for DriverMessage {
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello(hello) => envelope(3, hello),
            Self::Device(device) => envelope(4, device),
            Self::State(state) => envelope(5, state),
        }
    }

    fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        let (kind, body) = open(bytes)?;
        Ok(Some(match kind {
            3 => Self::Hello(body_of(kind, body)?),
            4 => Self::Device(body_of(kind, body)?),
            5 => Self::State(body_of(kind, body)?),
            _ => return Ok(None),
        }))
    }
}

/// `{ 0 => kind, 1 => body }`.
fn envelope<T: Encode<()>>(kind: u32, body: &T) -> Vec<u8> {
    let mut e = Encoder::new(Vec::new());
    let written = (e.map(2).and_then(|e| e.u32(0)).and_then(|e| e.u32(kind)))
        .and_then(|e| e.u32(1))
        .and_then(|e| e.encode(body));
    #[allow(
        clippy::expect_used,
        reason = "a vector does not fail, and no body type reports an error"
    )]
    written.expect("encoding to a Vec does not fail");
    e.into_writer()
}

/// The kind of a message and the bytes of its body. Keys other than 0
/// and 1 are skipped; a map with no body gives an empty slice.
fn open(bytes: &[u8]) -> Result<(u64, &[u8]), Error> {
    let not_cbor = |_| Error::NotCbor;
    let mut d = Decoder::new(bytes);
    let len = d.map().map_err(not_cbor)?;
    let (mut kind, mut body) = (None, &bytes[..0]);
    let mut entries = 0_u64;
    loop {
        match len {
            Some(len) if entries == len => break,
            None if d.datatype().map_err(not_cbor)? == Type::Break => {
                d.skip().map_err(not_cbor)?;
                break;
            }
            _ => {}
        }
        entries += 1;
        let key = match d.datatype().map_err(not_cbor)? {
            Type::U8 | Type::U16 | Type::U32 | Type::U64 => Some(d.u64().map_err(not_cbor)?),
            _ => {
                d.skip().map_err(not_cbor)?;
                None
            }
        };
        let start = d.position();
        d.skip().map_err(not_cbor)?;
        match key {
            Some(0) => {
                let mut value = Decoder::new(&bytes[start..d.position()]);
                kind = Some(value.u64().map_err(not_cbor)?);
            }
            Some(1) => body = &bytes[start..d.position()],
            _ => {}
        }
    }
    if d.position() != bytes.len() {
        return Err(Error::NotCbor);
    }
    Ok((kind.ok_or(Error::NotCbor)?, body))
}

fn body_of<'b, T: Decode<'b, ()>>(kind: u64, body: &'b [u8]) -> Result<T, Error> {
    minicbor::decode(body).map_err(|error| Error::Invalid(format!("kind {kind}: {error}")))
}

/// An `f32` as single precision. Decoding takes half, single and double
/// precision, as other CBOR libraries write them.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "the derive passes the field by reference"
)]
mod float {
    use minicbor::data::Type;
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.f32(*value).map(|_| ())
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a double-precision value is narrowed to the f32 of the type"
    )]
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<f32, DecodeError> {
        match d.datatype()? {
            Type::F64 => d.f64().map(|value| value as f32),
            _ => d.f32(),
        }
    }
}

/// An `Option<f32>` as [`float`]: the derive leaves `None` out, and a
/// `null` decodes as `None`.
#[expect(
    clippy::ref_option,
    clippy::trivially_copy_pass_by_ref,
    reason = "the derive passes the field by reference"
)]
mod float_or_nil {
    use minicbor::data::Type;
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    pub fn encode<Ctx, W: Write>(
        value: &Option<f32>,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        match value {
            Some(value) => super::float::encode(value, e, ctx),
            None => e.null().map(|_| ()),
        }
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<Option<f32>, DecodeError> {
        if d.datatype()? == Type::Null {
            d.null()?;
            Ok(None)
        } else {
            super::float::decode(d, ctx).map(Some)
        }
    }
}
